//! Reads HTML into blocks: web pages, book chapters, notebook tables.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use base64::Engine as _;
use ego_tree::iter::Edge;
use ego_tree::{NodeId, NodeRef};
use scraper::node::Element;
use scraper::{ElementRef, Html, Node};

use super::article;
use super::css::Css;
use super::markup::{
    Align, Block, Inlines, Link, ListItem, Piece, Run, Style, numbers, to_markdown,
};
use super::table::{Cell, build_table};
use super::{Assets, Converted, Metadata, language, mathml, text, xml};

type NodeOf<'a> = NodeRef<'a, Node>;

/// Elements nested deeper than this contribute their text and nothing else.
const MAX_DEPTH: usize = 192;
/// Longest text that still passes for a footnote.
const MAX_NOTE_LEN: usize = 6000;
/// Longest text that still passes for the title of a callout.
const MAX_TITLE_LEN: usize = 200;

/// The document around a page: where its links lead and its images live.
pub trait Host {
    /// Turn an image reference into one the renderers can follow.
    fn image(&mut self, src: &str) -> Option<String>;
    /// Keep an image the page holds inline.
    fn embed(&mut self, name: &str, bytes: Vec<u8>) -> String;
    fn link(&self, href: &str) -> Option<Link>;
    /// The key under which links find the element with this id.
    fn anchor(&self, id: &str) -> String;
}

/// A page on its own, as saved from a browser or fetched from a URL.
#[derive(Default)]
struct Page {
    assets: Assets,
}

impl Host for Page {
    fn image(&mut self, src: &str) -> Option<String> {
        if let Some((name, bytes)) = data_uri(src) {
            return Some(self.embed(&name, bytes));
        }
        match scheme(src) {
            Some("http" | "https") => Some(src.to_string()),
            Some(_) => None,
            None if src.starts_with("//") => Some(format!("https:{src}")),
            None => {
                let file = src.split(['?', '#']).next().unwrap_or_default();
                (!file.is_empty()).then(|| percent_decode(file))
            }
        }
    }

    fn embed(&mut self, name: &str, bytes: Vec<u8>) -> String {
        self.assets.insert(name, bytes)
    }

    fn link(&self, href: &str) -> Option<Link> {
        match href.strip_prefix('#') {
            Some("") => None,
            Some(id) => Some(Link::Internal(percent_decode(id))),
            None => safe_url(href).map(Link::Url),
        }
    }

    fn anchor(&self, id: &str) -> String {
        id.to_string()
    }
}

/// Convert a web page, keeping the article and leaving the site around it.
pub fn convert(bytes: &[u8]) -> Converted {
    let mut source = text::decode(bytes, declared_charset(bytes).as_deref());
    if is_xhtml(&source) {
        source = xml::expand_empty_tags(&source).into_owned();
    }
    let page = Html::parse_document(&source);
    let mut css = Css::default();
    for sheet in elements(page.tree.root()).filter(|element| element.value().name() == "style") {
        css.add(&sheet.text().collect::<String>());
    }
    let mut host = Page::default();
    let article = article::find(&page, &mut css);
    let mut blocks = read_page(&page, &css, &article.navigation, &mut 0, &mut host);
    let is_bare = |block: &Block| matches!(block, Block::Heading { .. } | Block::Anchor(_));
    if blocks.iter().all(is_bare) && !article.navigation.is_empty() {
        // On a page that only leads to others, the links are the content.
        blocks = read_page(&page, &css, &HashSet::new(), &mut 0, &mut host);
    }
    let titled = |title: &str| {
        let mut headings = blocks.iter().filter_map(|block| match block {
            Block::Heading { level, content } => Some((*level, content.plain())),
            _ => None,
        });
        headings.clone().any(|(level, _)| level == 1)
            || headings
                .next()
                .is_some_and(|(_, text)| text.eq_ignore_ascii_case(title))
    };
    if let Some(title) = article.title.as_deref().filter(|title| !titled(title)) {
        blocks.insert(
            0,
            Block::Heading {
                level: 1,
                content: Inlines::text(title),
            },
        );
    }
    Converted {
        body: to_markdown(&blocks),
        metadata: Metadata {
            title: article.title,
            author: meta_content(&page, &["author", "article:author"]),
            lang: elements(page.tree.root())
                .find_map(|element| element.value().attr("lang"))
                .map(str::to_string),
            date: None,
        },
        assets: host.assets,
    }
}

/// Whether a page is written as XML, where `<script src="a.js"/>` is complete.
/// To an HTML parser, everything after it would be part of the script.
fn is_xhtml(source: &str) -> bool {
    let head: String = source.chars().take(2048).collect();
    head.trim_start().starts_with("<?xml") || head.contains("http://www.w3.org/1999/xhtml")
}

/// The first `<meta>` with one of these names that says something.
fn meta_content(page: &Html, names: &[&str]) -> Option<String> {
    elements(page.tree.root()).find_map(|element| {
        let value = element.value();
        let name = value.attr("name").or_else(|| value.attr("property"))?;
        let content = value.attr("content")?.trim();
        let wanted = value.name() == "meta" && names.contains(&name);
        // Some sites link to a profile instead of naming anyone.
        (wanted && !content.is_empty() && scheme(content).is_none()).then(|| content.to_string())
    })
}

/// Convert a fragment that belongs to a larger document, adding its images to
/// that document's.
pub fn fragment(source: &str, assets: &mut Assets) -> Vec<Block> {
    let page = Html::parse_document(source);
    let mut host = Page {
        assets: std::mem::take(assets),
    };
    let blocks = read_page(&page, &Css::default(), &HashSet::new(), &mut 0, &mut host);
    *assets = host.assets;
    blocks
}

/// Read everything on a page except the elements in `navigation`. `numbering`
/// counts footnotes across pages of one document.
pub fn read_page(
    page: &Html,
    css: &Css,
    navigation: &HashSet<NodeId>,
    numbering: &mut usize,
    host: &mut dyn Host,
) -> Vec<Block> {
    let root = page.tree.root();
    let notes = Notes::find(root, host, numbering);
    let mut reader = Reader {
        host,
        css,
        navigation,
        tex: TexDelimiters::of(page),
        notes: &notes,
        inline_notes: Vec::new(),
        numbering,
        in_note: false,
        used: HashSet::new(),
        depth: 0,
    };
    let mut flow = Flow::default();
    reader.node(root, &Context::default(), &mut flow);
    let mut blocks = flow.finish();
    spell_out_initials(&mut blocks);
    for note in &notes.list {
        let Some(node) = page.tree.get(note.body) else {
            continue;
        };
        reader.in_note = true;
        let mut flow = Flow::default();
        reader.children(node, &Context::default(), &mut flow);
        let mut body = flow.finish();
        trim_label(&mut body, &note.label);
        blocks.push(Block::Footnote {
            name: note.name.clone(),
            blocks: body,
        });
    }
    blocks.append(&mut reader.inline_notes);
    blocks
}

/// Put the letter back that a chapter starts with. Old books draw it, so the
/// first word begins with a picture that has the letter as its description.
fn spell_out_initials(blocks: &mut Vec<Block>) {
    let mut at = 0;
    while at + 1 < blocks.len() {
        if let [Block::Image { alt, .. }, Block::Paragraph(text)] = &mut blocks[at..at + 2]
            && is_initial(alt)
            && let Some(Run {
                piece: Piece::Text(first),
                ..
            }) = text.0.first_mut()
            && first.trim_start().starts_with(char::is_uppercase)
        {
            first.insert_str(0, alt);
            blocks.remove(at);
        }
        at += 1;
    }
}

/// A capital letter, perhaps after a quotation mark.
fn is_initial(alt: &str) -> bool {
    let letter = alt.trim_start_matches(['"', '\'', '“', '‘', '«', '„']);
    let mut chars = letter.chars();
    chars.next().is_some_and(char::is_uppercase) && chars.next().is_none()
}

/// Formatting inherited from the elements around a node.
#[derive(Debug, Clone, Default)]
struct Context {
    style: Style,
    link: Option<Link>,
    in_heading: bool,
    /// Inside a list of footnotes, whose own heading and rule say nothing.
    in_note_list: bool,
}

/// Blocks collected so far and the line being filled.
#[derive(Debug, Default)]
struct Flow {
    blocks: Vec<Block>,
    line: Inlines,
    anchors: Vec<String>,
    checked: Option<bool>,
}

impl Flow {
    fn push(&mut self, block: Block) {
        self.flush();
        self.place_anchors();
        self.blocks.push(block);
    }

    fn place_anchors(&mut self) {
        self.blocks
            .extend(self.anchors.drain(..).map(Block::Anchor));
    }

    /// End the paragraph. Two line breaks in a row end one too, which is how
    /// older pages separate them.
    fn flush(&mut self) {
        let runs = std::mem::take(&mut self.line).0;
        let mut paragraph = Inlines::default();
        let mut breaks = 0;
        for run in runs {
            let blank = matches!(&run.piece, Piece::Text(text) if text.trim().is_empty());
            if run.piece == Piece::Break {
                breaks += 1;
            } else if !blank {
                if breaks > 1 {
                    self.end_paragraph(std::mem::take(&mut paragraph));
                }
                breaks = 0;
            }
            paragraph.0.push(run);
        }
        self.end_paragraph(paragraph);
    }

    fn end_paragraph(&mut self, paragraph: Inlines) {
        if paragraph.is_blank() {
            return;
        }
        self.place_anchors();
        let mut visible = paragraph
            .0
            .iter()
            .filter(|run| !matches!(&run.piece, Piece::Text(text) if text.trim().is_empty()));
        let block = match (visible.next(), visible.next()) {
            (
                Some(Run {
                    piece: Piece::Image { alt, src },
                    ..
                }),
                None,
            ) => Block::Image {
                alt: alt.clone(),
                src: src.clone(),
            },
            _ => Block::Paragraph(paragraph),
        };
        self.blocks.push(block);
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush();
        self.place_anchors();
        self.blocks
    }
}

struct Reader<'a> {
    host: &'a mut dyn Host,
    css: &'a Css,
    navigation: &'a HashSet<NodeId>,
    tex: TexDelimiters,
    notes: &'a Notes,
    /// Footnotes written out where they are mentioned.
    inline_notes: Vec<Block>,
    numbering: &'a mut usize,
    in_note: bool,
    /// Captions and titles already shown with what they belong to.
    used: HashSet<NodeId>,
    depth: usize,
}

impl Reader<'_> {
    fn node(&mut self, node: NodeOf<'_>, context: &Context, flow: &mut Flow) {
        match node.value() {
            Node::Text(text) => self.text(text, context, flow),
            Node::Element(element) => self.descend(node, context, flow, |reader, flow| {
                reader.element(node, element, context, flow);
            }),
            _ => self.children(node, context, flow),
        }
    }

    fn children(&mut self, node: NodeOf<'_>, context: &Context, flow: &mut Flow) {
        for child in node.children() {
            self.node(child, context, flow);
        }
    }

    /// Go one level deeper, or settle for the text when it's too deep.
    fn descend(
        &mut self,
        node: NodeOf<'_>,
        context: &Context,
        flow: &mut Flow,
        read: impl FnOnce(&mut Self, &mut Flow),
    ) {
        if self.depth >= MAX_DEPTH {
            let text = Piece::Text(text_of(node));
            flow.line.push(text, context.style, context.link.clone());
            return;
        }
        self.depth += 1;
        read(self, flow);
        self.depth -= 1;
    }

    /// Children as blocks of their own.
    fn nested(&mut self, node: NodeOf<'_>, context: &Context) -> Vec<Block> {
        let mut flow = Flow::default();
        self.children(node, context, &mut flow);
        flow.finish()
    }

    /// Children squeezed onto one line.
    fn inline(&mut self, node: NodeOf<'_>, context: &Context) -> Inlines {
        flatten(&self.nested(node, context))
    }

    fn text(&mut self, text: &str, context: &Context, flow: &mut Flow) {
        for part in self.tex.split(text) {
            match part {
                TexPart::Text(text) => {
                    let piece = Piece::Text(text.to_string());
                    flow.line.push(piece, context.style, context.link.clone());
                }
                TexPart::Math { tex, display: true } => flow.push(Block::Math(tex.to_string())),
                TexPart::Math { tex, .. } => {
                    let piece = Piece::Math(tex.to_string());
                    flow.line.push(piece, Style::default(), None);
                }
            }
        }
    }

    fn element(&mut self, node: NodeOf<'_>, element: &Element, context: &Context, flow: &mut Flow) {
        let name = element.name();
        if self.notes.bodies.contains(&node.id()) || self.used.contains(&node.id()) {
            // Notes are shown at the end; links to them still land here.
            return;
        }
        if self.leaves_out(node, element) {
            return;
        }
        if let Some(id) = element.id().or_else(|| element.attr("name"))
            && !id.is_empty()
            && name != "meta"
            && name != "input"
        {
            // The anchor belongs to what follows, not to the line before it.
            if is_block(name) || starts_block(name) {
                flow.flush();
            }
            flow.anchors.push(self.host.anchor(id));
        }
        if is_page_number(node, element) {
            return;
        }
        let hint = self.css.hint(element);
        let mut context = context.clone();
        context.style = hint.apply(context.style);
        let context = &mut context;
        match name {
            "br" => flow.line.push(Piece::Break, context.style, None),
            "hr" if !context.in_note_list => flow.push(Block::Rule),
            "hr" | "rp" => {}
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.heading(node, name, context, flow),
            "ul" | "ol" | "menu" | "dir" => {
                context.in_note_list |= self.is_note_list(node, element);
                self.list(node, element, context, flow);
            }
            "dl" => {
                flow.flush();
                self.definitions(node, context, flow);
            }
            "pre" | "listing" | "xmp" => {
                let code = ElementRef::wrap(node).map(code_block);
                flow.push(code.unwrap_or(Block::Rule));
            }
            "blockquote" => {
                let blocks = self.nested(node, context);
                flow.push(Block::Quote(blocks));
            }
            "table" => self.table(node, element, context, flow),
            _ if is_figure(node) => self.figure(node, context, flow),
            "summary" | "legend" | "caption" => {
                context.style.bold = true;
                self.block(node, context, flow);
            }
            "math" => {
                let (tex, display) = math_source(node, element);
                push_math(tex, display, flow);
            }
            "script" => {
                // MathJax keeps its formulas in scripts.
                let kind = element.attr("type").unwrap_or_default();
                if kind.starts_with("math/tex") {
                    let display = kind.contains("mode=display");
                    push_math(text_of(node), display, flow);
                }
            }
            "svg" => self.svg(node, element, context, flow),
            "img" | "image" | "picture" => self.image(node, element, context, flow),
            "input" => {
                if element.attr("type") == Some("checkbox")
                    && flow.checked.is_none()
                    && flow.blocks.is_empty()
                    && flow.line.is_blank()
                {
                    flow.checked = Some(element.attr("checked").is_some());
                }
            }
            "a" => self.link(node, element, context, flow),
            _ if is_block(name) && callout(element).is_some() => {
                self.callout(node, element, context, flow);
            }
            _ if is_block(name) => {
                context.in_note_list |= self.is_note_list(node, element);
                self.block(node, context, flow);
            }
            _ if hint.block == Some(true) => {
                flow.flush();
                self.inline_element(node, element, context, flow);
                flow.flush();
            }
            _ => self.inline_element(node, element, context, flow),
        }
    }

    /// Whether an element is nothing to read.
    fn leaves_out(&self, node: NodeOf<'_>, element: &Element) -> bool {
        is_invisible(node, element)
            || self.navigation.contains(&node.id())
            || self.css.hides(element) && math_in(node).is_none()
    }

    /// Whether the notes in here are shown elsewhere, all of them footnotes.
    fn is_note_list(&self, node: NodeOf<'_>, element: &Element) -> bool {
        is_note_list(element) && elements(node).any(|child| self.notes.bodies.contains(&child.id()))
    }

    fn callout(&mut self, node: NodeOf<'_>, element: &Element, context: &Context, flow: &mut Flow) {
        let kind = callout(element).unwrap_or("note");
        let mut title = kind.to_string();
        if let Some(label) = callout_title(node) {
            title = self.inline(*label, context).plain();
            self.used.insert(label.id());
        }
        let blocks = self.nested(node, context);
        if !blocks.iter().all(|block| matches!(block, Block::Anchor(_))) {
            flow.push(Block::Alert {
                kind,
                title,
                blocks,
            });
        } else if title != kind {
            flow.push(Block::Paragraph(Inlines::text(title)));
        }
    }

    fn block(&mut self, node: NodeOf<'_>, context: &Context, flow: &mut Flow) {
        flow.flush();
        self.children(node, context, flow);
        flow.flush();
    }

    /// `LaTeXML`, and with it arXiv, puts a footnote's text next to its mark.
    fn inline_note(&mut self, node: NodeOf<'_>, flow: &mut Flow) -> bool {
        let has = |element: &Element, name: &str| element.classes().any(|class| class == name);
        let Some(content) = elements(node).find(|child| has(child.value(), "ltx_note_content"))
        else {
            return false;
        };
        let mut inner = Flow::default();
        for child in content.children() {
            let mark = child.value().as_element().is_some_and(|element| {
                has(element, "ltx_note_mark") || has(element, "ltx_tag_note")
            });
            if !mark {
                self.node(child, &Context::default(), &mut inner);
            }
        }
        *self.numbering += 1;
        let name = self.numbering.to_string();
        self.inline_notes.push(Block::Footnote {
            name: name.clone(),
            blocks: inner.finish(),
        });
        flow.line
            .push(Piece::Footnote(name), Style::default(), None);
        true
    }

    fn inline_element(
        &mut self,
        node: NodeOf<'_>,
        element: &Element,
        context: &mut Context,
        flow: &mut Flow,
    ) {
        let style = &mut context.style;
        match element.name() {
            "b" | "strong" => style.bold = true,
            "i" | "em" | "dfn" | "var" => style.italic = true,
            // LaTeXML wraps citation numbers in it.
            "cite" => style.italic |= !element.classes().any(|class| class.starts_with("ltx_")),
            "u" | "ins" => style.underline = true,
            "s" | "strike" | "del" => style.strike = true,
            "mark" => style.mark = true,
            "sup" => style.sup = true,
            "sub" => style.sub = true,
            "code" | "kbd" | "samp" | "tt" => {
                let code = text_of(node);
                let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
                flow.line
                    .push(Piece::Code(code), context.style, context.link.clone());
                return;
            }
            "q" => {
                let mut quote = |mark: &str| {
                    let piece = Piece::Text(mark.to_string());
                    flow.line.push(piece, context.style, context.link.clone());
                };
                quote("\u{201c}");
                self.children(node, context, flow);
                let piece = Piece::Text("\u{201d}".to_string());
                flow.line.push(piece, context.style, context.link.clone());
                return;
            }
            _ if is_fraction_group(node, element) => {
                let bracket = |mark: &str, flow: &mut Flow| {
                    let piece = Piece::Text(mark.to_string());
                    flow.line.push(piece, context.style, context.link.clone());
                };
                bracket("(", flow);
                self.children(node, context, flow);
                bracket(")", flow);
                return;
            }
            "rt" => {
                let reading = format!("({})", text_of(node).trim());
                flow.line
                    .push(Piece::Text(reading), context.style, context.link.clone());
                return;
            }
            _ => {
                if element.classes().any(|class| class == "ltx_note")
                    && self.inline_note(node, flow)
                {
                    return;
                }
                // Pandoc writes formulas as `<span class="math">\(x\)</span>`.
                if element
                    .classes()
                    .any(|class| class == "math" || class == "arithmatex")
                {
                    let tex = text_of(node);
                    if let Some((tex, display)) = delimited_tex(tex.trim()) {
                        push_math(tex.to_string(), display, flow);
                        return;
                    }
                }
            }
        }
        self.children(node, context, flow);
    }

    fn heading(&mut self, node: NodeOf<'_>, name: &str, context: &mut Context, flow: &mut Flow) {
        if context.in_note_list {
            return;
        }
        context.in_heading = true;
        let level = name[1..].parse().unwrap_or(6);
        let mut inner = Flow::default();
        self.children(node, context, &mut inner);
        flow.anchors.append(&mut inner.anchors);
        let mut line = flatten(&inner.finish());
        // A picture can't sit in a heading, but its text can.
        let mut images = Vec::new();
        for run in &mut line.0 {
            run.style.bold = false;
            if let Piece::Image { alt, src } = &run.piece {
                images.push(Block::Image {
                    alt: String::new(),
                    src: src.clone(),
                });
                run.piece = Piece::Text(alt.clone());
            }
        }
        if !line.is_blank() {
            flow.push(Block::Heading {
                level,
                content: line,
            });
        }
        for image in images {
            flow.push(image);
        }
    }

    fn link(
        &mut self,
        node: NodeOf<'_>,
        element: &Element,
        context: &mut Context,
        flow: &mut Flow,
    ) {
        if let Some(note) = self.notes.references.get(&node.id()) {
            let name = self.notes.list[*note].name.clone();
            flow.line
                .push(Piece::Footnote(name), Style::default(), None);
            return;
        }
        let text = text_of(node);
        let label = text.trim();
        let link = element.attr("href").and_then(|href| self.host.link(href));
        let internal = matches!(link, Some(Link::Internal(_)));
        if internal && self.in_note && (is_backlink(element, label) || note_label(label).is_some())
        {
            return;
        }
        if internal && matches!(label, "¶" | "#" | "§" | "\u{200b}" | "🔗") {
            return;
        }
        if context.in_heading && internal {
            // A permalink next to the title, or the title linking to itself.
            if !label.chars().any(char::is_alphanumeric)
                && node.children().all(|child| child.value().is_text())
                || label.eq_ignore_ascii_case("permalink")
                || element.attr("aria-hidden") == Some("true")
            {
                return;
            }
            self.children(node, context, flow);
            return;
        }
        if link.is_some() {
            context.link = link;
        }
        self.children(node, context, flow);
    }

    fn list(&mut self, node: NodeOf<'_>, element: &Element, context: &Context, flow: &mut Flow) {
        let ordered = element.name() == "ol";
        let number = |element: &Element, name| element.attr(name)?.trim().parse::<u64>().ok();
        let mut start = number(element, "start").unwrap_or(1);
        let mut items: Vec<ListItem> = Vec::new();
        // Text that isn't in an item continues the one above it.
        let mut loose = Flow::default();
        let settle = |loose: &mut Flow, items: &mut Vec<ListItem>, flow: &mut Flow| {
            let blocks = std::mem::take(loose).finish();
            match items.last_mut() {
                Some(last) => last.blocks.extend(blocks),
                None => blocks.into_iter().for_each(|block| flow.push(block)),
            }
        };
        for child in node.children() {
            let item = match child.value() {
                Node::Element(item) => item,
                Node::Text(_) => {
                    self.node(child, context, &mut loose);
                    continue;
                }
                _ => continue,
            };
            let name = item.name();
            if name != "li" && !is_block(name) && !starts_block(name) {
                self.node(child, context, &mut loose);
                continue;
            }
            settle(&mut loose, &mut items, flow);
            let mut inner = Flow::default();
            self.node(child, context, &mut inner);
            let checked = inner.checked.filter(|_| name == "li");
            let blocks = inner.finish();
            // A list placed straight into a list belongs to the item above.
            if matches!(name, "ul" | "ol")
                && let Some(last) = items.last_mut()
            {
                last.blocks.extend(blocks);
                continue;
            }
            let next = u64::try_from(items.len())
                .unwrap_or(0)
                .saturating_add(start);
            // Notes are printed elsewhere, and the items around them keep
            // their numbers.
            let is_note = self.notes.bodies.contains(&child.id());
            let value = number(item, "value").filter(|_| ordered && name == "li");
            let value = value.unwrap_or(next);
            if is_note || value != next {
                if !items.is_empty() {
                    let items = std::mem::take(&mut items);
                    let start = ordered.then_some(start);
                    flow.push(Block::List { start, items });
                }
                start = value.saturating_add(u64::from(is_note));
            }
            if is_note {
                continue;
            }
            items.push(ListItem { checked, blocks });
        }
        settle(&mut loose, &mut items, flow);
        let start = ordered.then_some(start);
        flow.push(Block::List { start, items });
    }

    fn definitions(&mut self, node: NodeOf<'_>, context: &Context, flow: &mut Flow) {
        for child in node.children() {
            let element = match child.value() {
                Node::Element(element) => element,
                Node::Text(_) => {
                    self.node(child, context, flow);
                    continue;
                }
                _ => continue,
            };
            if self.notes.bodies.contains(&child.id()) {
                continue;
            }
            let groups_terms = || {
                let mut parts = child.children().filter_map(ElementRef::wrap);
                parts.any(|part| matches!(part.value().name(), "dt" | "dd"))
            };
            match element.name() {
                "dt" => {
                    let mut inner = Flow::default();
                    self.node(child, context, &mut inner);
                    flow.anchors.append(&mut inner.anchors);
                    let term = flatten(&inner.finish());
                    flow.push(Block::Definition {
                        term,
                        details: Vec::new(),
                    });
                }
                "dd" => {
                    let mut inner = Flow::default();
                    self.node(child, context, &mut inner);
                    let mut blocks = inner.finish();
                    flow.flush();
                    match flow.blocks.last_mut() {
                        Some(Block::Definition { details, .. }) => details.append(&mut blocks),
                        _ => blocks.into_iter().for_each(|block| flow.push(block)),
                    }
                }
                _ if groups_terms() && !self.leaves_out(child, element) => {
                    self.descend(child, context, flow, |reader, flow| {
                        reader.definitions(child, context, flow);
                    });
                }
                _ => self.node(child, context, flow),
            }
        }
        flow.flush();
    }

    fn table(&mut self, node: NodeOf<'_>, element: &Element, context: &Context, flow: &mut Flow) {
        let rows = rows_of(node);
        if let Some(code) = code_listing(node, element, &rows) {
            flow.push(code);
            return;
        }
        if element.classes().any(|class| class == "ltx_eqn_table") {
            for row in &rows {
                equation(row, flow);
            }
            return;
        }
        let mut parts = node.children().filter_map(ElementRef::wrap);
        if let Some(caption) = parts.find(|part| part.value().name() == "caption") {
            self.node(*caption, context, flow);
        }
        if is_layout(element, &rows) {
            flow.flush();
            for cell in rows.iter().flat_map(|row| &row.cells) {
                if !self.leaves_out(**cell, cell.value()) {
                    self.block(**cell, context, flow);
                }
            }
            return;
        }
        let rows = &rows[self.table_banner(&rows, context, flow)..];
        let mut grid = Vec::with_capacity(rows.len());
        let mut header_rows = 0;
        for (idx, row) in rows.iter().enumerate() {
            let is_header = |cell: &ElementRef<'_>| cell.value().name() == "th";
            if idx == header_rows && (row.in_head || idx == 0 && row.cells.iter().all(is_header)) {
                header_rows += 1;
            }
            let mut cells = Vec::with_capacity(row.cells.len());
            for cell in &row.cells {
                let element = cell.value();
                let span = |name| {
                    let span = element.attr(name).and_then(|span| span.trim().parse().ok());
                    span.unwrap_or(1)
                };
                let hint = self.css.hint(element);
                let mut line = self.inline(**cell, context);
                if idx >= header_rows && is_header(cell) {
                    for run in &mut line.0 {
                        run.style.bold = true;
                    }
                }
                cells.push(Cell {
                    content: line,
                    align: hint.align.unwrap_or(match element.attr("align") {
                        Some("center") => Align::Center,
                        Some("right") => Align::Right,
                        Some("left") => Align::Left,
                        _ => Align::None,
                    }),
                    columns: span("colspan"),
                    rows: span("rowspan"),
                });
            }
            grid.push(cells);
        }
        if let Some(table) = build_table(grid, header_rows) {
            flow.push(table);
        }
    }

    /// Info boxes start with rows that go all the way across and hold a title
    /// and a picture. There's no room for either in a cell, so they go in front.
    /// Returns how many rows that were.
    fn table_banner(&mut self, rows: &[Row<'_>], context: &Context, flow: &mut Flow) -> usize {
        let banner = rows.iter().take_while(|row| {
            let spans = |cell: &ElementRef<'_>| cell.value().attr("colspan").is_some();
            matches!(row.cells.as_slice(), [cell] if spans(cell))
        });
        let last = banner
            .enumerate()
            .filter(|(_, row)| has_picture(*row.cells[0]))
            .last();
        let rows = &rows[..last.map_or(0, |(idx, _)| idx + 1)];
        flow.flush();
        for row in rows {
            self.block(*row.cells[0], context, flow);
        }
        rows.len()
    }

    fn figure(&mut self, node: NodeOf<'_>, context: &Context, flow: &mut Flow) {
        let caption = elements(node).find(|child| {
            let element = child.value();
            let is_caption =
                element.name() == "figcaption" || element.classes().any(|class| class == "caption");
            // The parts of a figure can have captions of their own.
            let figure = || child.ancestors().find(|around| is_figure(*around));
            is_caption && figure().is_some_and(|figure| figure.id() == node.id())
        });
        let Some(caption) = caption else {
            self.block(node, context, flow);
            return;
        };
        let mut legend = self.inline(*caption, context);
        self.used.insert(caption.id());
        let mut inner = Flow::default();
        self.children(node, context, &mut inner);
        flow.flush();
        flow.anchors.append(&mut inner.anchors);
        let mut blocks = inner.finish();
        // Both renderers print an image's text under it, as a caption.
        if let [Block::Image { alt, .. }] = blocks.as_mut_slice()
            && !legend.is_blank()
        {
            *alt = legend.plain();
            legend = Inlines::default();
        }
        for block in blocks {
            flow.push(block);
        }
        if !legend.is_blank() {
            for run in &mut legend.0 {
                run.style.italic = true;
            }
            flow.push(Block::Paragraph(legend));
        }
    }

    fn image(&mut self, node: NodeOf<'_>, element: &Element, context: &Context, flow: &mut Flow) {
        let img = if element.name() == "picture" {
            elements(node).find(|child| child.value().name() == "img")
        } else {
            ElementRef::wrap(node)
        };
        let Some(img) = img else {
            return;
        };
        let element = img.value();
        let tiny = |name| {
            element
                .attr(name)
                .and_then(|size| size.trim_end_matches("px").parse::<f32>().ok())
                .is_some_and(|size| size <= 2.0)
        };
        if tiny("width") || tiny("height") {
            return;
        }
        let Some(src) = image_source(node, element).and_then(|src| self.host.image(&src)) else {
            return;
        };
        let alt = element.attr("alt").or_else(|| element.attr("title"));
        flow.line.push(
            Piece::Image {
                alt: alt.unwrap_or_default().to_string(),
                src,
            },
            Style::default(),
            context.link.clone(),
        );
    }

    /// Diagrams become images. Icons go: they repeat what the text says.
    fn svg(&mut self, node: NodeOf<'_>, element: &Element, context: &Context, flow: &mut Flow) {
        // EPUB covers wrap a bitmap in an SVG to scale it.
        if let Some(image) = elements(node).find(|child| child.value().name() == "image") {
            self.image(*image, image.value(), context, flow);
            return;
        }
        if context.link.is_some() || context.in_heading || !is_drawing(element) {
            return;
        }
        let title = elements(node).find(|child| child.value().name() == "title");
        let src = self.host.embed("figure.svg", svg_source(node).into_bytes());
        flow.line.push(
            Piece::Image {
                alt: title
                    .map(|title| title.text().collect())
                    .unwrap_or_default(),
                src,
            },
            Style::default(),
            None,
        );
    }
}

// ─── Elements ────────────────────────────────────────────────────

/// Every element below a node, in document order.
pub fn elements(node: NodeOf<'_>) -> impl Iterator<Item = ElementRef<'_>> {
    node.descendants().skip(1).filter_map(ElementRef::wrap)
}

/// Text below a node, leaving out what never shows.
pub fn text_of(node: NodeOf<'_>) -> String {
    let mut out = String::new();
    let mut hidden: Option<NodeId> = None;
    for edge in node.traverse() {
        match edge {
            Edge::Open(child) => match child.value() {
                _ if hidden.is_some() => {}
                Node::Text(text) => out.push_str(text),
                Node::Element(element)
                    if child != node
                        && (is_invisible(child, element) || element.attr("hidden").is_some()) =>
                {
                    hidden = Some(child.id());
                }
                Node::Element(element) if element.name() == "br" => out.push('\n'),
                _ => {}
            },
            Edge::Close(child) if hidden == Some(child.id()) => hidden = None,
            Edge::Close(_) => {}
        }
    }
    out
}

/// Whether an element is part of a line of text.
pub fn is_inline(name: &str) -> bool {
    !is_block(name) && !starts_block(name)
}

pub fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "body"
            | "center"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "footer"
            | "form"
            | "header"
            | "hgroup"
            | "html"
            | "li"
            | "main"
            | "nav"
            | "p"
            | "search"
            | "section"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
    )
}

fn is_figure(node: NodeOf<'_>) -> bool {
    node.value()
        .as_element()
        .is_some_and(|element| element.name() == "figure" || element.attr("role") == Some("figure"))
}

/// Elements with a reader of their own that also end the line before them.
fn starts_block(name: &str) -> bool {
    matches!(
        name,
        "h1" | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "menu"
            | "dir"
            | "dl"
            | "pre"
            | "listing"
            | "xmp"
            | "blockquote"
            | "figure"
    )
}

/// Page numbers of a print edition, scattered through a book's text.
///
/// The same names are given to whole chapters that start on a new page.
fn is_page_number(node: NodeOf<'_>, element: &Element) -> bool {
    let marked = element.attr("role") == Some("doc-pagebreak")
        || element
            .attr("epub:type")
            .is_some_and(|kind| kind.contains("pagebreak"))
        || element
            .classes()
            .any(|class| matches!(class, "pagenum" | "pageno" | "pagebreak"));
    marked && !has_picture(node) && text_of(node).trim().chars().count() <= 16
}

/// The kind of callout an element is, across the names documentation tools
/// use for them.
fn callout(element: &Element) -> Option<&'static str> {
    let classes: Vec<String> = element.classes().map(str::to_lowercase).collect();
    let boxed = classes.iter().any(|class| {
        matches!(
            class.as_str(),
            "admonition"
                | "markdown-alert"
                | "callout"
                | "notecard"
                | "theme-admonition"
                | "starlight-aside"
                | "custom-block"
                | "alert"
        )
    });
    if !boxed {
        return None;
    }
    let is = |names: &[&str]| {
        classes
            .iter()
            .flat_map(|class| class.split('-'))
            .any(|word| names.contains(&word))
    };
    Some(if is(&["danger", "caution", "error", "bug", "failure"]) {
        "caution"
    } else if is(&["warning", "attention"]) {
        "warning"
    } else if is(&["important"]) {
        "important"
    } else if is(&["tip", "hint", "success"]) {
        "tip"
    } else {
        "note"
    })
}

/// The element a callout starts with, if it's marked as the title.
fn callout_title(callout: NodeOf<'_>) -> Option<ElementRef<'_>> {
    for child in callout.descendants().skip(1) {
        match child.value() {
            Node::Text(text) if !text.trim().is_empty() => return None,
            Node::Element(element)
                if element.classes().any(|class| {
                    class.contains("title") || class.contains("heading") || class == "label"
                }) =>
            {
                return ElementRef::wrap(child)
                    .filter(|_| text_of(child).chars().count() <= MAX_TITLE_LEN);
            }
            _ => {}
        }
    }
    None
}

/// Elements that never show text, whatever the page is about.
pub fn is_invisible(node: NodeOf<'_>, element: &Element) -> bool {
    // Buttons do something, but the one in a heading opens what it names.
    let is_button = element.name() == "button"
        && node
            .ancestors()
            .find(|it| is_title(*it))
            .is_none_or(|it| is_extra(node, it))
        && !node.descendants().any(is_title);
    is_button || shows_no_text(node, element)
}

/// The same without a look at buttons.
fn shows_no_text(node: NodeOf<'_>, element: &Element) -> bool {
    let name = element.name();
    let dead = matches!(
        name,
        "style"
            | "template"
            | "head"
            | "noscript"
            | "iframe"
            | "object"
            | "embed"
            | "canvas"
            | "audio"
            | "video"
            | "select"
            | "textarea"
            | "datalist"
            | "title"
    );
    let is_script = name == "script"
        && !element
            .attr("type")
            .is_some_and(|kind| kind.starts_with("math/"));
    let is_closed = name == "dialog" && element.attr("open").is_none();
    // MathJax draws a formula next to the source it keeps for screen readers.
    let is_drawn = name == "mjx-math"
        || matches!(name, "nobr" | "img") && element.attr("aria-hidden") == Some("true")
        // Doxygen's search results, before anyone has searched.
        || element.id() == Some("MSearchResultsWindow");
    dead || is_script
        || is_closed
        || is_drawn
        || element.classes().any(|class| {
            matches!(
                class,
                "sr-only" | "visually-hidden" | "screen-reader-text" | "visuallyhidden"
            ) && !is_fraction_sign(node)
                || matches!(
                    class,
                    "ltx_tag_item"
                        | "mw-editsection"
                        | "mw-cite-backlink"
                        | "MathJax_Preview"
                        | "katex-html"
                        | "zeroclipboard-container"
                )
                // The text is the name of an icon, which a font turns into it.
                || class.starts_with("material-icons")
                || class.starts_with("material-symbols")
        })
}

/// Whether hidden text is the sign that a fraction's layout stands in for.
/// Without it, one half reads as 12 and one and a half as 112.
fn is_fraction_sign(node: NodeOf<'_>) -> bool {
    let mut children = node.children();
    matches!(
        (children.next().map(|child| child.value()), children.next()),
        (Some(Node::Text(text)), None) if matches!(text.trim(), "/" | "+")
    )
}

/// Whether this is one side of a stacked fraction that needs parentheses
/// when written on one line.
fn is_fraction_group(node: NodeOf<'_>, element: &Element) -> bool {
    let has_class = |element: &Element, name: &str| element.classes().any(|class| class == name);
    (has_class(element, "num") || has_class(element, "den"))
        && node
            .parent()
            .and_then(|parent| parent.value().as_element())
            .is_some_and(|parent| has_class(parent, "tion"))
        && text_of(node).trim().contains(char::is_whitespace)
}

/// The address to load an image from. Pages that load images late leave a
/// placeholder in `src` and the real address elsewhere.
fn image_source(node: NodeOf<'_>, img: &Element) -> Option<String> {
    let largest = |set: &str| {
        let candidates = set.split(", ").filter_map(|candidate| {
            let mut words = candidate.split_whitespace();
            let url = words.next()?;
            let size = words
                .next()
                .and_then(|size| size.trim_end_matches(['w', 'x']).parse::<f32>().ok());
            Some((url.trim_end_matches(','), size.unwrap_or(1.0)))
        });
        candidates
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(url, _)| url.to_string())
    };
    // Inside an SVG, `xlink:href` has a namespace that `attr` doesn't look in.
    let direct = img
        .attr("src")
        .or_else(|| {
            img.attrs()
                .find(|(name, _)| *name == "href")
                .map(|(_, url)| url)
        })
        .map(str::trim)
        .filter(|src| !src.is_empty());
    let late = ["data-src", "data-original", "data-lazy-src", "data-url"]
        .iter()
        .find_map(|name| img.attr(name))
        .map(str::to_string);
    match direct {
        Some(src) if late.is_none() || !(src.starts_with("data:") && src.len() < 400) => {
            Some(src.to_string())
        }
        _ => late
            .or_else(|| {
                img.attr("srcset")
                    .or(img.attr("data-srcset"))
                    .and_then(largest)
            })
            .or_else(|| {
                elements(node)
                    .filter(|child| child.value().name() == "source")
                    .find_map(|source| source.value().attr("srcset").and_then(largest))
            }),
    }
}

/// Whether an inline SVG is big enough to be a figure.
fn is_drawing(element: &Element) -> bool {
    const SMALLEST: f32 = 64.0;
    let size = |name| {
        element
            .attr(name)
            .and_then(|size| size.trim_end_matches("px").parse::<f32>().ok())
    };
    let view_box: Vec<f32> = element
        .attr("viewBox")
        .unwrap_or_default()
        .split([' ', ','])
        .filter_map(|number| number.parse().ok())
        .collect();
    let width = size("width").or(view_box.get(2).copied());
    let height = size("height").or(view_box.get(3).copied());
    width.is_some_and(|width| width >= SMALLEST) && height.is_some_and(|height| height >= SMALLEST)
}

/// An inline SVG as a file of its own. HTML forgives much that XML doesn't,
/// such as `&nbsp;`, `<br>`, and prefixes nobody declared.
fn svg_source(svg: NodeOf<'_>) -> String {
    let is_name = |name: &str| {
        name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    };
    let tag = |element: &Element| {
        let name = element.name();
        if is_name(name) {
            name.to_string()
        } else {
            "g".to_string()
        }
    };
    let mut out = String::new();
    for edge in svg.traverse() {
        match edge {
            Edge::Open(node) => match node.value() {
                Node::Text(text) => escape_xml(text, &mut out),
                Node::Element(element) => {
                    let _ = write!(out, "<{}", tag(element));
                    if node == svg {
                        out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
                    }
                    let mut seen = HashSet::from(["xmlns"]);
                    for (name, value) in element.attrs() {
                        if is_name(name) && seen.insert(name) {
                            let _ = write!(out, " {name}=\"");
                            escape_xml(value, &mut out);
                            out.push('"');
                        }
                    }
                    out.push_str(if node.has_children() { ">" } else { "/>" });
                }
                _ => {}
            },
            Edge::Close(node) => {
                if let Some(element) = node.value().as_element().filter(|_| node.has_children()) {
                    let _ = write!(out, "</{}>", tag(element));
                }
            }
        }
    }
    out
}

fn escape_xml(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\t' => out.push(ch),
            _ if ch.is_control() => {}
            _ => out.push(ch),
        }
    }
}

// ─── Code ────────────────────────────────────────────────────────

fn code_block(pre: ElementRef<'_>) -> Block {
    let mut text = String::new();
    code_text(*pre, &mut text, 0);
    let text = text.strip_prefix('\n').unwrap_or(&text);
    Block::Code {
        lang: code_language(pre),
        text: text.trim_end().to_string(),
    }
}

/// Names the part of the page that follows, like the question of an answer.
fn is_title(node: NodeOf<'_>) -> bool {
    node.value().as_element().is_some_and(|element| {
        matches!(
            element.name(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "summary" | "dt"
        ) || element.attr("role") == Some("heading")
    })
}

/// Whether a button only does something with its title, such as copying it: it
/// says little, and less than the rest of the title.
fn is_extra(button: NodeOf<'_>, title: NodeOf<'_>) -> bool {
    /// Letters in "Copy link to section", and a few more.
    const LITTLE: usize = 24;
    /// Nodes and characters to look at. A title can have thousands of buttons.
    const ENOUGH: usize = 4000;
    let letters = |node: NodeOf<'_>| {
        let mut count = 0;
        let mut left = ENOUGH;
        let mut hidden: Option<NodeId> = None;
        for edge in node.traverse() {
            match edge {
                Edge::Close(it) if hidden == Some(it.id()) => hidden = None,
                Edge::Open(it) if hidden.is_none() => match it.value() {
                    Node::Text(text) => {
                        for ch in text.chars().take(left) {
                            count += usize::from(ch.is_alphanumeric());
                            left -= 1;
                        }
                    }
                    Node::Element(element)
                        if shows_no_text(it, element) || element.attr("hidden").is_some() =>
                    {
                        hidden = Some(it.id());
                    }
                    _ => {}
                },
                _ => {}
            }
            left = left.saturating_sub(1);
            if count >= LITTLE * 2 || left == 0 {
                break;
            }
        }
        count
    };
    let own = letters(button);
    own < LITTLE && own * 2 < letters(title)
}

/// Text of a code listing without its line numbers and buttons.
fn code_text(node: NodeOf<'_>, out: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for child in node.children() {
        match child.value() {
            Node::Text(text) => out.push_str(text),
            Node::Element(element) => {
                let gutter = element.classes().any(|class| {
                    matches!(
                        class,
                        "lineno"
                            | "linenos"
                            | "linenumber"
                            | "line-number"
                            | "line-numbers-rows"
                            | "gutter"
                            | "hljs-ln-numbers"
                            | "ln"
                            | "boring"
                            | "copy"
                            | "copybtn"
                    )
                });
                if gutter || matches!(element.name(), "button" | "style" | "script") {
                    continue;
                }
                if element.name() == "br" {
                    out.push('\n');
                    continue;
                }
                let start = out.len();
                code_text(child, out, depth + 1);
                // Some highlighters set each line as a block of its own.
                if matches!(element.name(), "div" | "li" | "tr" | "p")
                    && out.len() > start
                    && !out.ends_with('\n')
                {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
}

/// The language a listing declares, wherever its highlighter put it.
fn code_language(pre: ElementRef<'_>) -> String {
    let inner = pre
        .child_elements()
        .find(|child| child.value().name() == "code");
    let around = pre.ancestors().take(3).filter_map(ElementRef::wrap);
    let candidates: Vec<&Element> = inner
        .into_iter()
        .chain([pre])
        .chain(around)
        .map(|element| element.value())
        .collect();
    for element in &candidates {
        let attribute = ["data-lang", "data-language", "data-code-language"]
            .iter()
            .find_map(|name| element.attr(name));
        let class = element.classes().find_map(|class| {
            [
                "language-",
                "lang-",
                "highlight-source-",
                "highlight-text-",
                "highlight-",
            ]
            .iter()
            .find_map(|prefix| class.strip_prefix(prefix))
        });
        // `<pre class="brush: js; title: x">`
        let brush = element
            .attr("class")
            .and_then(|class| class.split_once("brush:"))
            .and_then(|(_, rest)| rest.split([';', ' ']).find(|word| !word.is_empty()));
        if let Some(name) = attribute.or(brush).or(class)
            && let Some(token) = language::by_label(name)
        {
            return token;
        }
    }
    // Pandoc and highlight.js name the language as a class among others.
    candidates
        .iter()
        .filter(|element| {
            element
                .classes()
                .any(|class| matches!(class, "sourceCode" | "hljs" | "highlight" | "code"))
        })
        .flat_map(|element| element.classes())
        .filter(|class| !matches!(*class, "sourceCode" | "hljs" | "highlight" | "code"))
        .find_map(language::by_known_label)
        .unwrap_or_default()
}

// ─── Tables ──────────────────────────────────────────────────────

struct Row<'a> {
    cells: Vec<ElementRef<'a>>,
    in_head: bool,
}

/// Rows of a table, not counting those of tables inside it.
fn rows_of(table: NodeOf<'_>) -> Vec<Row<'_>> {
    let mut rows = Vec::new();
    for child in table.children().filter_map(ElementRef::wrap) {
        match child.value().name() {
            "tr" => rows.push(row_of(child, false)),
            section @ ("thead" | "tbody" | "tfoot") => rows.extend(
                child
                    .child_elements()
                    .filter(|row| row.value().name() == "tr")
                    .map(|row| row_of(row, section == "thead")),
            ),
            _ => {}
        }
    }
    rows
}

fn row_of(row: ElementRef<'_>, in_head: bool) -> Row<'_> {
    Row {
        cells: row
            .child_elements()
            .filter(|cell| matches!(cell.value().name(), "td" | "th"))
            .collect(),
        in_head,
    }
}

/// `LaTeXML` lines up the parts of an equation, and its number, in table cells.
fn equation(row: &Row<'_>, flow: &mut Flow) {
    let mut tex: Vec<String> = row
        .cells
        .iter()
        .flat_map(|cell| elements(**cell))
        .filter(|child| child.value().name() == "math")
        .map(|math| math_source(*math, math.value()).0)
        .collect();
    let number: String = row
        .cells
        .iter()
        .flat_map(|cell| elements(**cell))
        .filter(|child| {
            child
                .value()
                .classes()
                .any(|class| class == "ltx_tag_equation")
        })
        .map(|tag| text_of(*tag).trim().to_string())
        .collect();
    if !number.is_empty() && !tex.is_empty() {
        tex.push(format!("\\qquad \\text{{{number}}}"));
    }
    flow.push(Block::Math(tex.join(" ")));
}

/// Highlighters set line numbers and code side by side in a table.
fn code_listing(table: NodeOf<'_>, element: &Element, rows: &[Row<'_>]) -> Option<Block> {
    let mut last_number = None;
    let mut listings = elements(table).filter(|child| {
        child.value().name() == "pre" && text_of(**child).contains(char::is_alphabetic)
    });
    if let ([_], Some(pre), None) = (rows, listings.next(), listings.next()) {
        let mut inside = false;
        let is_alone = table.traverse().all(|edge| match edge {
            Edge::Open(node) | Edge::Close(node) if node == *pre => {
                inside = !inside;
                true
            }
            Edge::Open(node) if !inside => {
                let text = node.value().as_text();
                text.is_none_or(|text| counts_on(text, &mut last_number))
            }
            _ => true,
        });
        return is_alone.then(|| code_block(pre));
    }

    let marked = element
        .classes()
        .flat_map(|class| class.split(|ch: char| !ch.is_alphanumeric()))
        .any(|word| matches!(word, "highlight" | "rouge" | "code" | "hljs" | "linenos"));
    if !marked || elements(table).any(|child| child.value().name() == "pre") {
        return None;
    }
    // One line to a row: perhaps its number, then the code.
    let mut text = String::new();
    for row in rows {
        let (code, before) = row.cells.split_last()?;
        let mut numbers = before.iter().map(|cell| text_of(**cell));
        if !numbers.all(|number| counts_on(&number, &mut last_number)) {
            return None;
        }
        code_text(**code, &mut text, 0);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    Some(Block::Code {
        lang: ElementRef::wrap(table)
            .map(code_language)
            .unwrap_or_default(),
        text: text.trim_end().to_string(),
    })
}

/// Whether a text is made of line numbers, going on from the last one.
fn counts_on(text: &str, last: &mut Option<usize>) -> bool {
    text.split_whitespace().all(|word| {
        let number: Option<usize> = word.parse().ok();
        let is_next = number
            .is_some_and(|number| last.is_none_or(|last| last.checked_add(1) == Some(number)));
        *last = number;
        is_next
    })
}

/// Whether a table arranges a page rather than data.
fn is_layout(element: &Element, rows: &[Row<'_>]) -> bool {
    if matches!(element.attr("role"), Some("presentation" | "none")) {
        return true;
    }
    let cells = || rows.iter().flat_map(|row| &row.cells);
    if cells().any(|cell| cell.value().name() == "th") {
        return false;
    }
    let widest = rows.iter().map(|row| row.cells.len()).max().unwrap_or(0);
    widest <= 1
        || rows.len() == 1 && cells().any(|cell| has_picture(**cell))
        || cells().any(|cell| {
            elements(**cell).any(|child| {
                matches!(
                    child.value().name(),
                    "table" | "h1" | "h2" | "h3" | "h4" | "pre" | "blockquote" | "article"
                )
            })
        })
}

fn has_picture(node: NodeOf<'_>) -> bool {
    elements(node).any(|child| matches!(child.value().name(), "img" | "picture"))
}

/// Squeeze blocks onto one line, for places that hold nothing else.
pub fn flatten(blocks: &[Block]) -> Inlines {
    let mut out = Inlines::default();
    for block in blocks {
        flatten_into(block, &mut out);
    }
    out
}

fn flatten_into(block: &Block, out: &mut Inlines) {
    let plain = Style::default();
    let line = |out: &mut Inlines, runs: &[Run]| {
        if !out.0.is_empty() && !runs.is_empty() {
            out.push(Piece::Break, plain, None);
        }
        out.0.extend(runs.iter().cloned());
    };
    let one = |piece| {
        [Run {
            piece,
            style: plain,
            link: None,
        }]
    };
    match block {
        Block::Heading { content, .. } | Block::Paragraph(content) => line(out, &content.0),
        Block::Code { text, .. } => {
            for code in text.lines().filter(|code| !code.trim().is_empty()) {
                line(out, &one(Piece::Code(code.to_string())));
            }
        }
        Block::Math(tex) => line(out, &one(Piece::Math(tex.clone()))),
        Block::Image { alt, src } => {
            let (alt, src) = (alt.clone(), src.clone());
            line(out, &one(Piece::Image { alt, src }));
        }
        Block::Quote(blocks) | Block::Alert { blocks, .. } | Block::Footnote { blocks, .. } => {
            for block in blocks {
                flatten_into(block, out);
            }
        }
        Block::List { start, items } => {
            for (number, item) in numbers(*start, items.len()).zip(items) {
                let marker = match (item.checked, start) {
                    (Some(true), _) => "☑ ".to_string(),
                    (Some(false), _) => "☐ ".to_string(),
                    (None, Some(_)) => format!("{number}. "),
                    (None, None) => "• ".to_string(),
                };
                let mut runs = one(Piece::Text(marker)).to_vec();
                runs.extend(flatten(&item.blocks).0);
                line(out, &runs);
            }
        }
        Block::Definition { term, details } => {
            line(out, &term.0);
            for block in details {
                flatten_into(block, out);
            }
        }
        Block::Table { header, rows, .. } => {
            for row in std::iter::once(header).chain(rows) {
                let mut runs = Vec::new();
                for cell in row.iter().filter(|cell| !cell.is_blank()) {
                    if !runs.is_empty() {
                        runs.extend(one(Piece::Text(", ".to_string())));
                    }
                    runs.extend(cell.0.iter().cloned());
                }
                line(out, &runs);
            }
        }
        Block::Raw(text) => line(out, &one(Piece::Text(text.clone()))),
        Block::Anchor(_) | Block::Rule => {}
    }
}

// ─── Math ────────────────────────────────────────────────────────

fn push_math(tex: String, display: bool, flow: &mut Flow) {
    if display {
        flow.push(Block::Math(tex));
    } else {
        flow.line.push(Piece::Math(tex), Style::default(), None);
    }
}

fn math_in(node: NodeOf<'_>) -> Option<ElementRef<'_>> {
    elements(node).find(|child| child.value().name() == "math")
}

/// LaTeX source of a `MathML` element, which most generators keep alongside.
fn math_source(node: NodeOf<'_>, element: &Element) -> (String, bool) {
    let display = element.attr("display") == Some("block")
        || node
            .ancestors()
            .take(4)
            .filter_map(ElementRef::wrap)
            .any(|around| {
                around
                    .value()
                    .classes()
                    .any(|class| class == "katex-display")
                    || around.value().attr("display") == Some("true")
            });
    let annotation = elements(node).find(|child| {
        child.value().name() == "annotation"
            && child
                .value()
                .attr("encoding")
                .is_some_and(|encoding| encoding.to_ascii_lowercase().contains("tex"))
    });
    let source = annotation
        .map(|annotation| annotation.text().collect::<String>())
        .or_else(|| element.attr("alttext").map(str::to_string));
    let source = source.unwrap_or_else(|| mathml::to_latex(node));
    (source.trim().to_string(), display)
}

fn delimited_tex(text: &str) -> Option<(&str, bool)> {
    [
        ("\\(", "\\)", false),
        ("\\[", "\\]", true),
        ("$$", "$$", true),
    ]
    .iter()
    .find_map(|(open, close, display)| {
        let tex = text.strip_prefix(open)?.strip_suffix(close)?;
        Some((tex, *display))
    })
}

/// Delimiters a page's math script looks for in its text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TexDelimiters {
    enabled: bool,
    single_dollar: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum TexPart<'a> {
    Text(&'a str),
    Math { tex: &'a str, display: bool },
}

impl TexDelimiters {
    fn of(page: &Html) -> Self {
        let mut found = Self::default();
        for script in elements(page.tree.root()).filter(|child| child.value().name() == "script") {
            let src = script.value().attr("src").unwrap_or_default();
            let body: String = script.text().collect();
            let names = |name: &str| src.to_ascii_lowercase().contains(name) || body.contains(name);
            found.enabled |= names("mathjax") || names("MathJax") || names("auto-render");
            found.single_dollar |= ["['$'", "[\"$\"", "left: '$'", "left: \"$\"", "left:\"$\""]
                .iter()
                .any(|setting| body.contains(setting));
        }
        found
    }

    fn split(self, text: &str) -> Vec<TexPart<'_>> {
        if !self.enabled {
            return vec![TexPart::Text(text)];
        }
        // `$$` is listed first, so it wins over `$` at the same place.
        let mut delimiters: Vec<TexDelimiter> = [
            ("$$", "$$", true),
            ("\\[", "\\]", true),
            ("\\(", "\\)", false),
            ("$", "$", false),
        ]
        .into_iter()
        .filter(|(open, ..)| *open != "$" || self.single_dollar)
        .map(|(open, close, display)| TexDelimiter {
            open,
            close,
            display,
            next: text.find(open),
        })
        .collect();

        let mut parts = Vec::new();
        let mut from = 0;
        loop {
            for delimiter in &mut delimiters {
                // Only look again once the last find is behind.
                if delimiter.next.is_some_and(|next| next < from) {
                    delimiter.next = text[from..].find(delimiter.open).map(|at| at + from);
                }
            }
            let nearest = delimiters
                .iter()
                .filter_map(|delimiter| Some((delimiter.next?, delimiter)))
                .min_by_key(|(start, _)| *start);
            let Some((start, delimiter)) = nearest else {
                break;
            };
            let inside = &text[start + delimiter.open.len()..];
            let Some(len) = inside.find(delimiter.close).filter(|len| *len > 0) else {
                break;
            };
            if start > from {
                parts.push(TexPart::Text(&text[from..start]));
            }
            parts.push(TexPart::Math {
                tex: &inside[..len],
                display: delimiter.display,
            });
            from = start + delimiter.open.len() + len + delimiter.close.len();
        }
        if from < text.len() {
            parts.push(TexPart::Text(&text[from..]));
        }
        parts
    }
}

struct TexDelimiter {
    open: &'static str,
    close: &'static str,
    display: bool,
    /// Where it opens next.
    next: Option<usize>,
}

// ─── Footnotes ───────────────────────────────────────────────────

#[derive(Debug)]
struct Note {
    name: String,
    /// The mark in the text, repeated at the start of many notes.
    label: String,
    body: NodeId,
}

/// Footnotes of a page: which links refer to one, and which elements hold
/// their text.
#[derive(Debug, Default)]
struct Notes {
    list: Vec<Note>,
    references: HashMap<NodeId, usize>,
    bodies: HashSet<NodeId>,
}

impl Notes {
    fn find(root: NodeOf<'_>, host: &dyn Host, numbering: &mut usize) -> Self {
        let mut notes = Self::default();
        let links: Vec<(ElementRef<'_>, String, String)> = elements(root)
            .filter(|element| element.value().name() == "a")
            .filter_map(|link| {
                let Some(Link::Internal(key)) = host.link(link.value().attr("href")?) else {
                    return None;
                };
                Some((link, key, reference_label(link)?))
            })
            .collect();
        if links.is_empty() {
            return notes;
        }
        let mut order = HashMap::new();
        let mut targets = HashMap::new();
        for (idx, element) in elements(root).enumerate() {
            order.insert(element.id(), idx);
            let value = element.value();
            for id in [value.id(), value.attr("name")].into_iter().flatten() {
                targets.entry(host.anchor(id)).or_insert(element);
            }
        }
        let mut known: HashMap<NodeId, usize> = HashMap::new();
        for (link, key, label) in links {
            let Some(body) = targets.get(&key).and_then(|target| note_body(*target)) else {
                continue;
            };
            // Notes link back to the text they came from. Those links look
            // like references too, but they sit inside a note.
            let is_note = |id: NodeId| id == body.id() || notes.bodies.contains(&id);
            if link.ancestors().any(|around| is_note(around.id())) {
                continue;
            }
            if let Some(idx) = known.get(&body.id()) {
                notes.references.insert(link.id(), *idx);
                continue;
            }
            let comes_later = order.get(&body.id()) > order.get(&link.id());
            if !comes_later || text_of(*body).len() > MAX_NOTE_LEN {
                continue;
            }
            *numbering += 1;
            known.insert(body.id(), notes.list.len());
            notes.references.insert(link.id(), notes.list.len());
            notes.bodies.insert(body.id());
            notes.list.push(Note {
                name: numbering.to_string(),
                label,
                body: body.id(),
            });
        }
        notes
    }
}

/// The mark of a link that looks like a footnote reference.
fn reference_label(link: ElementRef<'_>) -> Option<String> {
    let element = link.value();
    let explicit = element.attr("role") == Some("doc-noteref")
        || element
            .attr("epub:type")
            .is_some_and(|kind| kind.contains("noteref"))
        || element.attr("data-footnote-ref").is_some()
        || element
            .classes()
            .any(|class| matches!(class, "footnote-ref" | "footnote-reference" | "noteref"))
        || link
            .parent()
            .and_then(ElementRef::wrap)
            .is_some_and(|around| {
                around.value().name() == "sup"
                    && around.value().classes().any(|class| class == "reference")
            });
    let text = text_of(*link);
    let label = note_label(text.trim());
    if explicit {
        return Some(label.unwrap_or(text.trim()).to_string());
    }
    let raised = |element: ElementRef<'_>| element.value().name() == "sup";
    let is_raised = link
        .ancestors()
        .take(3)
        .filter_map(ElementRef::wrap)
        .any(raised)
        || elements(*link).any(raised);
    label
        .filter(|label| is_raised || text.contains('[') || is_symbol(label))
        .map(str::to_string)
}

fn is_symbol(label: &str) -> bool {
    label
        .chars()
        .all(|ch| matches!(ch, '*' | '†' | '‡' | '§' | '¶'))
}

/// `1`, `[12]`, `(a)`, `*`, without the brackets.
fn note_label(text: &str) -> Option<&str> {
    let label = text
        .trim_matches(['[', ']', '(', ')', '.', ':', '{', '}'])
        .trim();
    let short = !label.is_empty() && label.chars().count() <= 4;
    let digits = label.chars().all(|ch| ch.is_ascii_digit());
    let letter = label.chars().count() == 1 && label.chars().all(char::is_alphabetic);
    let roman = label.chars().all(|ch| matches!(ch, 'i' | 'v' | 'x'));
    (short && (digits || letter || roman || is_symbol(label))).then_some(label)
}

/// The block that holds a note, given the element its link points at.
fn note_body(target: ElementRef<'_>) -> Option<ElementRef<'_>> {
    let holds_notes = |name: &str| {
        matches!(
            name,
            "li" | "aside" | "p" | "div" | "dd" | "section" | "blockquote"
        )
    };
    let body = std::iter::once(target)
        .chain(target.ancestors().filter_map(ElementRef::wrap))
        .find(|element| is_block(element.value().name()))
        .filter(|element| holds_notes(element.value().name()))?;
    // A paragraph alone in a list item leaves the bullet behind.
    let body = match body.parent().and_then(ElementRef::wrap) {
        Some(item) if item.value().name() == "li" && item.child_elements().next() == Some(body) => {
            item
        }
        _ => body,
    };
    let is_section = elements(*body).any(|child| {
        matches!(
            child.value().name(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        )
    });
    (!is_section).then_some(body)
}

fn is_note_list(element: &Element) -> bool {
    matches!(element.attr("role"), Some("doc-endnotes" | "doc-footnotes"))
        || element.attr("data-footnotes").is_some()
        || element
            .classes()
            .any(|class| matches!(class, "footnotes" | "footnote-list" | "endnotes"))
}

fn is_backlink(element: &Element, label: &str) -> bool {
    element.attr("role") == Some("doc-backlink")
        || element
            .classes()
            .any(|class| class.contains("backref") || class.contains("footnote-back"))
        || matches!(
            label,
            "" | "↩" | "↩︎" | "↑" | "^" | "⤴" | "←" | "[back]" | "back" | "Back"
        )
}

/// Drop the note's own number: the renderers print one.
fn trim_label(blocks: &mut [Block], label: &str) {
    let Some(Block::Paragraph(content)) = blocks
        .iter_mut()
        .find(|block| !matches!(block, Block::Anchor(_)))
    else {
        return;
    };
    let first = content.0.iter_mut().find_map(|run| match &mut run.piece {
        Piece::Text(text) if !text.trim().is_empty() => Some(text),
        _ => None,
    });
    if let Some(text) = first {
        let start = text.trim_start().trim_start_matches(['[', '(']);
        let rest = start.strip_prefix(label).unwrap_or(start);
        // `1 Text`, `1. Text`, and what is left of `[<a>1</a>] Text`.
        if rest.starts_with(|ch: char| !ch.is_alphanumeric()) {
            *text = rest
                .trim_start_matches(['.', ')', ']', ':', ' ', '\u{a0}'])
                .to_string();
        }
    }
}

// ─── Addresses ───────────────────────────────────────────────────

/// The scheme of a URL. A single letter is a Windows drive.
pub fn scheme(url: &str) -> Option<&str> {
    let (scheme, _) = url.split_once(':')?;
    let valid = scheme.len() > 1
        && scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'));
    valid.then_some(scheme)
}

/// A link target worth keeping: nothing that runs code or reads local files
/// just because a document says so.
pub fn safe_url(href: &str) -> Option<String> {
    let href: String = href.trim().chars().filter(|ch| !ch.is_control()).collect();
    let allowed = match scheme(&href) {
        None => !href.is_empty(),
        Some(scheme) => [
            "http", "https", "mailto", "tel", "ftp", "doi", "news", "irc",
        ]
        .iter()
        .any(|allowed| scheme.eq_ignore_ascii_case(allowed)),
    };
    allowed.then_some(href)
}

/// File name and content of a `data:` image.
pub fn data_uri(src: &str) -> Option<(String, Vec<u8>)> {
    let (header, data) = src.trim().strip_prefix("data:")?.split_once(',')?;
    let mime = header.split(';').next().unwrap_or_default();
    let kind = mime.strip_prefix("image/")?;
    let ext = match kind {
        "svg+xml" => "svg",
        "jpeg" => "jpg",
        "x-icon" | "vnd.microsoft.icon" => "ico",
        _ => kind,
    };
    let bytes = if header.ends_with(";base64") {
        decode_base64(data)?
    } else {
        percent_decode_bytes(data)
    };
    Some((format!("image.{ext}"), bytes))
}

/// Base64 with the line breaks and missing padding that turn up in practice.
pub fn decode_base64(data: &str) -> Option<Vec<u8>> {
    let data = percent_decode_bytes(data);
    let data: Vec<u8> = data
        .into_iter()
        .filter(|byte| !byte.is_ascii_whitespace() && *byte != b'=')
        .collect();
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(data)
        .ok()
}

pub fn percent_decode(text: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(text)).into_owned()
}

fn percent_decode_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while let Some(&byte) = bytes.get(idx) {
        let decoded = (byte == b'%')
            .then(|| text.get(idx + 1..idx + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(decoded.unwrap_or(byte));
        idx += if decoded.is_some() { 3 } else { 1 };
    }
    out
}

/// The encoding a page declares in its first kilobyte.
fn declared_charset(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase();
    let rest = &head[head.find("charset")? + "charset".len()..];
    let rest = rest.trim_start().strip_prefix('=')?;
    let name: String = rest
        .trim_start_matches([' ', '"', '\''])
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    /// Markdown for a page with this body and nothing around it.
    fn body(html: &str) -> String {
        convert(html.as_bytes()).body
    }

    #[test]
    fn text_formatting_carries_over() {
        assert_eq!(
            body(
                "<p>A <b>bold</b>, <i>italic </i>and <code>a`b</code>\n   <a href='https://e.com/x'>link <em>here</em></a>.<br>Next&nbsp;line H<sub>2</sub>O <mark>m</mark> <del>d</del> <kbd>Ctrl</kbd> <q>q</q></p>"
            ),
            "A **bold**, _italic_ and ``a`b`` [link _here_](https://e.com/x).\\\nNext\u{a0}line H~2~O ==m== ~~d~~ `Ctrl` \u{201c}q\u{201d}\n"
        );
    }

    #[test]
    fn page_structure_carries_over() {
        assert_eq!(
            body(
                "<h1>Title</h1><p>One</p><hr><blockquote><p>Said<footer>Someone</footer></blockquote>
                 <ol start=3><li>three<li><p>four</p><ul><li>nested</ul></ol>
                 <ul><li><input type=checkbox checked> done<li><input type=checkbox><p>open</p></ul>
                 <dl><dt>Term<dd>Meaning</dl><h7>odd</h7>"
            ),
            "# Title\n\nOne\n\n***\n\n> Said\n>\n> Someone\n\n3. three\n4. four\n   - nested\n\n- [x] done\n- [ ] open\n\nTerm\n\n: Meaning\n\nodd\n"
        );
    }

    #[test]
    fn code_blocks_know_their_language() {
        for (html, expected) in [
            (
                "<pre><code class='language-rust'>fn a() {\n    b&lt;c&gt;\n}\n</code></pre>",
                "```rust\nfn a() {\n    b<c>\n}\n```\n",
            ),
            (
                "<div class='highlight highlight-source-shell'><pre>ls</pre></div>",
                "```bash\nls\n```\n",
            ),
            (
                "<div class=sourceCode><pre class='sourceCode python'><code>x</code></pre></div>",
                "```python\nx\n```\n",
            ),
            (
                "<pre><code class='hljs typescript'>x</code></pre>",
                "```typescript\nx\n```\n",
            ),
            (
                "<pre class='brush: js; toolbar: false'>x</pre>",
                "```javascript\nx\n```\n",
            ),
            ("<pre class=lang-text>```</pre>", "````\n```\n````\n"),
            (
                "<table class=highlighttable><tr><td class=linenos><pre>1\n2</pre><td class=code><div class='highlight-go'><pre>a\nb</pre></div></table>",
                "```go\na\nb\n```\n",
            ),
            (
                "<pre><code><div><span class=lineno>1</span>a</div><div><span class=lineno>2</span>b</div></code></pre>",
                "```\na\nb\n```\n",
            ),
        ] {
            assert_eq!(body(html), expected, "{html}");
        }
    }

    #[test]
    fn data_tables_stay_tables() {
        assert_eq!(
            body(
                "<table><caption>Totals</caption><thead><tr><th>Name<th align=right>Sum</thead>
                 <tr><td>a|b<td>1<tr><td colspan=2><ul><li>x<li>y</ul></table>"
            ),
            "**Totals**\n\n| Name | Sum |\n| --- | --: |\n| a\\|b | 1 |\n| • x<br/>• y |  |\n"
        );
    }

    #[test]
    fn layout_tables_are_unwrapped() {
        assert_eq!(
            body("<table><tr><td><h2>Head</h2><p>Text<td><table><tr><td>in</table></table>"),
            "## Head\n\nText\n\nin\n"
        );
    }

    const PIXEL: &str = "data:image/png;base64,iVBORw0KGgo=";

    #[test]
    fn info_boxes_show_their_picture_in_front() {
        let page = format!(
            "<table><tr><th colspan=2>Mermaid<tr><td colspan=2><img src=\"{PIXEL}\"><div>By \
             someone</div><tr><th colspan=2>Facts<tr><th>Origin<td>Worldwide</table>"
        );
        let body = body(&page);
        let (before, table) = body.split_once('|').expect("a table");
        assert!(before.starts_with("Mermaid\n\n![](asset:"), "{body}");
        assert!(before.ends_with("By someone\n\n"), "{body}");
        assert!(table.contains("Facts"), "{body}");
        assert!(table.contains("Worldwide"), "{body}");
    }

    #[test]
    fn a_picture_next_to_its_text_is_not_a_table() {
        let page = format!("<table><tr><td>Words<td><img src=\"{PIXEL}\"></table>");
        let body = body(&page);
        assert!(body.starts_with("Words\n\n![](asset:"), "{body}");
    }

    #[test]
    fn captions_belong_to_their_picture() {
        for figure in [
            format!("<figure><img alt=a src=\"{PIXEL}\"><figcaption>The sea</figcaption></figure>"),
            format!(
                "<div role=figure><img alt=a src=\"{PIXEL}\"><span class=caption>The sea</span></div>"
            ),
        ] {
            assert!(body(&figure).starts_with("![The sea](asset:"), "{figure}");
        }
    }

    #[test]
    fn inline_elements_can_have_lines_of_their_own() {
        assert_eq!(
            body("<p>One <span style=\"display: block\">two</span> three"),
            "One\n\ntwo\n\nthree\n"
        );
    }

    #[test]
    fn drawn_initials_are_letters() {
        let start = |alt: &str, text: &str| {
            body(&format!(
                "<div><img alt='{alt}' src=\"{PIXEL}\"></div><p>{text}"
            ))
        };
        assert_eq!(start("A", "LICE was tired."), "ALICE was tired.\n");
        assert_eq!(start("\"C", "URIOUSER!\""), "\"CURIOUSER!\"\n");
        assert_eq!(start("A", "&nbsp;LARGE tree"), "A\u{a0}LARGE tree\n");
        for kept in [start("X", "marks the spot."), start("Map", "OF THE ISLAND")] {
            assert!(kept.starts_with("!["), "{kept}");
        }
    }

    const PROSE: &str = "A paragraph with enough ordinary words in it to count as prose.";
    const MENU: &str =
        "<ul><li><a href=/a>One page of many</a><li><a href=/b>Another page</a></ul>";

    #[test]
    fn site_chrome_is_left_behind() {
        let page = format!(
            "<!doctype html><title>Post | Site</title><style>p{{}}</style><script>alert(1)</script>
             <header role=banner><a href=/>Site</a><form><label>Search</label><input><button>Go</button></form></header>
             <nav><a href=/>Home</a></nav><div class=sidebar><h3>Popular</h3>{MENU}</div>
             <main><article><header><h1>Post<a class=headerlink href=#p>¶</a></h1></header>
             <p>{PROSE}</p><div role=toolbar><label>Tweet</label></div><button>Copy</button>
             <p hidden>secret</p></article></main>
             <footer>{MENU}</footer>"
        );
        let converted = convert(page.as_bytes());

        assert_eq!(converted.body, format!("# Post\n\n{PROSE}\n"));
        assert_eq!(converted.metadata.title.as_deref(), Some("Post"));
    }

    #[test]
    fn a_name_alone_drops_nothing() {
        for name in [
            "related",
            "comments",
            "sidebar",
            "sidebar-layout",
            "menu",
            "footer",
            "toc",
            "navigation",
            "share",
            "code-header",
            "advert",
            "breadcrumbs",
        ] {
            for tag in ["div", "section", "aside", "footer", "header"] {
                let page = format!(
                    "<main><h1>Post</h1><p>{PROSE}</p></main>
                     <{tag} id={name} class={name}><h2>Part</h2><p>Kept.</p></{tag}>"
                );
                assert_eq!(
                    body(&page),
                    format!("# Post\n\n{PROSE}\n\n## Part\n\nKept.\n"),
                    "{tag} {name}"
                );
            }
        }
    }

    #[test]
    fn links_are_a_menu_only_where_one_would_be() {
        let links = "[One page of many](/a)";
        for (page, is_kept) in [
            (format!("<div class=menu>{MENU}</div><p>{PROSE}"), false),
            (format!("<main><p>{PROSE}</main><div>{MENU}</div>"), false),
            (format!("<footer>{MENU}</footer><p>{PROSE}"), false),
            // What the page is about may well be a list of links.
            (format!("<h2>See also</h2>{MENU}<p>{PROSE}"), true),
            (format!("<main><p>{PROSE}</p>{MENU}</main>"), true),
            (
                format!("<main><p>{PROSE}</p><div>{MENU}</div></main>"),
                true,
            ),
            // The chapters of a book, on its first page.
            (
                format!(
                    "<section id=contents><h2>Contents</h2><div class=toctree>{MENU}</div></section><p>{PROSE}"
                ),
                true,
            ),
            (format!("<nav>{MENU}</nav>"), true),
        ] {
            assert_eq!(
                body(&page).contains(links),
                is_kept,
                "{page}\n{}",
                body(&page)
            );
        }
    }

    #[test]
    fn a_contents_list_of_the_page_itself_is_left_out() {
        let list = "<ul><li><a href=#a>Everything there is to know at the start</a>
             <li><a href=page.html#b>And what comes at the very end</a></ul>";
        for toc in [
            format!("<div class=toc><h3>Contents</h3>{list}</div>"),
            format!("<details><summary>Table of Contents</summary>{list}</details>"),
        ] {
            let page = format!("<h1>Post</h1>{toc}<h2 id=a>Start</h2><p>{PROSE}<h2 id=b>End</h2>");
            assert_eq!(
                body(&page),
                format!("# Post\n\n## Start\n\n{PROSE}\n\n## End\n"),
                "{toc}"
            );
        }
    }

    #[test]
    fn steps_to_the_next_page_are_left_out_with_their_titles() {
        let steps = "<table><tr><th colspan=2>Chapter 4. Security</th></tr><tr>
             <td><a accesskey=p href=a>Prev</a><td><a accesskey=n href=b>Next</a>
             <tr><td>4.1. Names<td>4.3. Users</table>";
        let page = |end: &str| {
            format!("<div class=navheader>{steps}</div><h1>4.2. Calls</h1><p>{PROSE}</p>{end}")
        };
        let expected = format!("# 4.2. Calls\n\n{PROSE}\n");
        assert_eq!(body(&page("")), expected);

        // Anything longer isn't a title.
        let long = format!(
            "<div class=navigation>{steps}<p>{}</p></div>",
            PROSE.repeat(5)
        );
        assert!(body(&page(&long)).contains(PROSE), "{}", body(&page(&long)));
        let footer = "<footer><a rel=prev href=a>Previous</a><a rel=next href=b>Next</a>
             <p>Copyright 2020, Someone</p></footer>";
        assert!(
            body(&page(footer)).ends_with("Copyright 2020, Someone\n"),
            "{}",
            body(&page(footer))
        );
    }

    #[test]
    fn navigation_that_holds_the_page_is_read() {
        for page in [
            format!("<nav><h1>Post</h1><p>{PROSE}</nav>"),
            format!("<div role=navigation><main><h1>Post</h1><p>{PROSE}</main></div>"),
        ] {
            assert_eq!(body(&page), format!("# Post\n\n{PROSE}\n"), "{page}");
        }
    }

    #[test]
    fn menus_in_the_cells_of_a_page_layout_are_left_out() {
        let page = format!("<table><tr><td class=navbar>{MENU}<td><h1>Post</h1><p>{PROSE}</table>");
        assert_eq!(body(&page), format!("# Post\n\n{PROSE}\n"));
    }

    #[test]
    fn hidden_text_shows_when_there_is_nothing_else() {
        let page = format!("<title>T</title><div hidden><p>{PROSE}</div>");
        assert_eq!(body(&page), format!("# T\n\n{PROSE}\n"));
        let page = format!("<p>{PROSE}<p hidden>A note to nobody.");
        assert_eq!(body(&page), format!("{PROSE}\n"));
        // Hidden from screen readers is not hidden.
        assert_eq!(
            body("<p>One <span aria-hidden=true>two</span>"),
            "One two\n"
        );
    }

    #[test]
    fn tabs_are_all_shown() {
        for (sheet, open) in [
            (
                ".tab{display:none} .tab.active{display:block}",
                "class='tab active'",
            ),
            (
                ".tab{display:none} .active{display:block}",
                "class='tab active'",
            ),
            (
                ".tab{display:none} #a:checked ~ .tab{display:block}",
                "class=tab",
            ),
            (
                ".tab{display:none} @media (min-width:1px){.tab{display:block}}",
                "class=tab",
            ),
            (".tab{display:none}", "class=tab style='display:block'"),
            (
                ".tab{display:none} #a:checked ~ #one, #b:checked ~ #two{display:block}",
                "class=tab id=one",
            ),
        ] {
            let page = format!(
                "<style>{sheet}</style><p>Pick.<div {open}>Linux</div><div class=tab id=two>Mac</div>"
            );
            assert_eq!(body(&page), "Pick.\n\nLinux\n\nMac\n", "{sheet}");
        }
        for sheet in [
            ".tab{display:none} p:hover .tab{display:block}",
            ".tab{display:none} @media print{.tab{display:block}}",
        ] {
            let page = format!("<style>{sheet}</style><p>Pick.<div class=tab>Mac</div>");
            assert_eq!(body(&page), "Pick.\n", "{sheet}");
        }
    }

    #[test]
    fn questions_stay_above_their_answers() {
        let page = "<p>Ask away.<h3><button>Why?</button></h3><div hidden=until-found>So.</div>\
             <button><h3>How?</h3></button><p>Thus. <button>Copy</button>";
        assert_eq!(
            body(page),
            "Ask away.\n\n### Why?\n\nSo.\n\n### How?\n\nThus.\n"
        );
        let page = "<dl><dt><button><span>Why?</span></button><dd>So.</dl>\
             <div role=heading><button>How?</button></div><p>Thus.\
             <h3>Install <button>Copy</button></h3><p>Like this.\
             <h3><button>Who?</button><span aria-hidden=true>+</span></h3><p>You.";
        let page = body(page);
        assert!(page.contains("### Who?"), "{page}");
        assert!(page.contains("Why?") && page.contains("How?"), "{page}");
        assert!(page.contains("### Install\n"), "{page}");
        // What nobody sees doesn't make a title any longer.
        for hidden in [
            "<svg><title>chevron down icon</title></svg>",
            "<span class=sr-only>opens in place</span>",
            "<span hidden>all about it</span>",
        ] {
            let page = body(&format!(
                "<h3><button>Shipping</button>{hidden}</h3><p>Two days."
            ));
            assert!(page.starts_with("### Shipping"), "{page}");
        }
    }

    #[test]
    fn a_page_of_links_shows_them_under_its_heading() {
        let links = "<li><a href=/a>One</a><li><a href=/b>Two</a>";
        let page = body(&format!("<h1>Site map</h1><nav><ul>{links}</ul></nav>"));
        assert!(page.starts_with("# Site map\n\n- [One]"), "{page}");
        assert!(page.contains("[Two]"), "{page}");
    }

    #[test]
    fn text_beside_code_in_a_table_is_kept() {
        assert_eq!(
            body("<table class=code><tr><td><p>Before</p><pre>x = 1</pre><p>After</p></table>"),
            "Before\n\n```\nx = 1\n```\n\nAfter\n"
        );
        for numbers in ["<pre>1\n2</pre>", "1<br>2"] {
            let page = format!("<table><tr><td>{numbers}<td><pre>x = 1\ny = 2</pre></table>");
            assert_eq!(body(&page), "```\nx = 1\ny = 2\n```\n", "{numbers}");
        }
        let numbered = "<table class=highlight><tr><td>1<td>x = 1<tr><td>2<td>y = 2</table>";
        assert_eq!(body(numbered), "```\nx = 1\ny = 2\n```\n");
        for page in [
            "<table class=code><tr><td>7<td>seven<tr><td>9<td>nine</table>",
            "<table class=barcodes><tr><td>8<td>eight<tr><td>9<td>nine</table>",
            "<table><tr><td>9<td>7<td><pre>nine</pre></table>",
            "<table><tr><td>18446744073709551615<td>9<td><pre>most</pre></table>",
        ] {
            assert!(body(page).contains('9'), "{page}\n{}", body(page));
        }
    }

    #[test]
    fn prose_outside_of_the_likely_article_is_kept() {
        let words = |n: usize| "Some words about how this thing works. ".repeat(n);
        let menu = "<ul><li><a href=/a>One page of many</a><li><a href=/b>Another page</a></ul>";
        for (page, kept) in [
            // Reference pages with a section for every function.
            (
                format!(
                    "<div class=section><h2>Functions</h2><p>{}</p></div><div class=section><h2>Types</h2><p>{}</p></div>",
                    words(20),
                    words(8)
                ),
                "## Types",
            ),
            (
                format!(
                    "<p>Before all that.{0}</p><div id=content><p>{0}</p></div>",
                    words(9)
                ),
                "Before all that.",
            ),
            (
                format!(
                    "<div>{menu}</div><div><p>{}</p><p>The last words.</p></div>",
                    words(9)
                ),
                "The last words.",
            ),
            // Marked, but it's only one of many.
            (
                format!(
                    "<article><p>{0}</p></article><article><p>Second. {0}</p></article>",
                    words(9)
                ),
                "Second.",
            ),
        ] {
            assert!(body(&page).contains(kept), "{page}\n\n{}", body(&page));
        }
        let page = format!("<div>{menu}</div><main><p>{}</p></main>", words(9));
        assert!(!body(&page).contains("Another page"), "{}", body(&page));
    }

    #[test]
    fn a_page_that_waits_for_its_script_is_readable() {
        for page in [
            "<style>body{visibility:hidden}</style><p>Text",
            "<body style='display:none'><p>Text",
            "<style>.app{display:none}</style><div class=app><p>Text</div>",
            "<body hidden><p>Text",
        ] {
            assert_eq!(body(page), "Text\n", "{page}");
        }
    }

    #[test]
    fn xml_pages_close_their_empty_elements() {
        let page = "<?xml version='1.0'?><html xmlns='http://www.w3.org/1999/xhtml'><head>
            <script src='a.js'/><title>T</title></head><body><a id='x'/><p>Text</p></body></html>";
        assert_eq!(convert(page.as_bytes()).body, "# T\n\nText\n");
    }

    #[test]
    fn text_outside_of_list_items_is_kept() {
        for (html, expected) in [
            ("<ul>loose<li>one</ul>", "loose\n\n- one\n"),
            (
                "<ul><li>one</li>and <b>more</b><li>two</ul>",
                "- one\n\n  and **more**\n\n- two\n",
            ),
            ("<dl>loose<dt>a<dd>b</dl>", "loose\n\na\n\n: b\n"),
            ("<dl><p>only text</p></dl>", "only text\n"),
            ("<dl><div><dt>a</dt><dd>b</dd></div></dl>", "a\n\n: b\n"),
            (
                "<ol><li>one<li value=5>five<li>six</ol>",
                "1. one\n\n5) five\n6) six\n",
            ),
            ("<ol><li>a<li><li>c<li></ol>", "1. a\n2.\n3. c\n"),
            ("<ul><li>a<li><li>c</ul>", "- a\n- c\n"),
            (
                "<ol start=18446744073709551615><li>a<li>b</ol>",
                "999999997. a\n999999998. b\n",
            ),
        ] {
            assert_eq!(body(html), expected, "{html}");
        }
    }

    #[test]
    fn captions_stay_with_their_own_figure() {
        let html = "<figure><figure><img src=a.png><figcaption>Apple</figcaption></figure>
            <figure><img src=b.png><figcaption>Pear</figcaption></figure>
            <div><figcaption>Both</figcaption></div></figure>";
        let text = body(html);
        for caption in ["Apple", "Pear", "Both"] {
            assert_eq!(text.matches(caption).count(), 1, "{text}");
        }
    }

    #[test]
    fn drawings_are_valid_xml_whatever_the_page_got_away_with() {
        let converted = convert(
            "<svg viewBox='0 0 200 100' xml:space=preserve><a xlink:href='#x' 1bad=y><text>a&nbsp;&amp;<tspan data-a='\"<'>b</tspan></text></a><path d='M0 0'></svg>"
                .as_bytes(),
        );
        let svg = converted.assets.get("asset:figure.svg").expect("svg");
        let svg = std::str::from_utf8(svg).expect("text");
        roxmltree::Document::parse(svg).expect(svg);
        assert!(svg.contains("href=\"#x\""), "{svg}");
        assert!(svg.contains("a\u{a0}&amp;<tspan"), "{svg}");
    }

    #[test]
    fn formulas_and_code_cannot_write_markdown() {
        for (html, inside) in [
            (
                "<script src=mathjax></script><p>\\[x\n\n# not a title\n\n![](http://e.com/x)\\]</p>",
                "$$",
            ),
            ("<ul><li><pre>a&#13;# b</pre></ul>", "```"),
        ] {
            let text = body(html);
            assert!(text.contains(inside), "{text}");
            let arena = comrak::Arena::new();
            let root = crate::render::markdown::parse(&arena, &text);
            let is_active = |value: &comrak::nodes::NodeValue| {
                use comrak::nodes::NodeValue::{Heading, Image};
                matches!(value, Heading(_) | Image(_))
            };
            assert!(
                !root
                    .descendants()
                    .any(|node| is_active(&node.data.borrow().value)),
                "{text}"
            );
        }
    }

    #[test]
    fn deep_nesting_is_flattened_in_every_element() {
        for (open, close) in [
            ("<figure>", ""),
            ("<ul><li>", ""),
            ("<dl><dt>", ""),
            ("<dl><div>", ""),
            ("<table><td>", ""),
            ("<figure><div><figcaption>", ""),
            ("<table><caption>", ""),
        ] {
            let html = open.repeat(300) + "leaf" + close;
            assert!(body(&html).contains("leaf"), "{open}");
        }
    }

    #[test]
    fn a_page_without_a_heading_gets_its_title() {
        let converted = convert(b"<title>Release notes - Tool</title><p>Text");

        assert_eq!(converted.body, "# Release notes\n\nText\n");
        assert_eq!(converted.metadata.title.as_deref(), Some("Release notes"));
    }

    #[test]
    fn images_find_their_real_source() {
        for (html, expected) in [
            (
                "<img src='a%20b.png?v=1' alt='An [image]'>",
                "![An \\[image\\]](<a b.png>)\n",
            ),
            (
                "<img src='https://e.com/a.png?v=1'>",
                "![](https://e.com/a.png?v=1)\n",
            ),
            ("<img src='//e.com/a.png'>", "![](https://e.com/a.png)\n"),
            (
                "<img src='data:image/gif;base64,R0lGOD' data-src='https://e.com/late.png'>",
                "![](https://e.com/late.png)\n",
            ),
            (
                "<picture><source srcset='s.webp 1x, l.webp 2x'><img></picture>",
                "![](l.webp)\n",
            ),
            ("<img src=pixel.gif width=1 height=1>", ""),
            ("<img src='file:///etc/passwd'>", ""),
            (
                "<figure><img src=a.png alt=x><figcaption>A <b>caption</b></figcaption></figure>",
                "![A caption](a.png)\n",
            ),
        ] {
            assert_eq!(body(html), expected, "{html}");
        }
    }

    #[test]
    fn inline_images_become_assets() {
        let converted = convert(
            b"<img src='data:image/png;base64,iVBO\nRw0K' alt=dot>
              <svg viewBox='0 0 200 100'><title>Chart</title><path d='M0 0'/></svg>
              <svg viewBox='0 0 16 16'><path/></svg>",
        );

        assert_eq!(
            converted.body,
            "![dot](asset:image.png) ![Chart](asset:figure.svg)\n"
        );
        let png = converted.assets.get("asset:image.png").expect("png");
        assert_eq!(png.as_ref(), b"\x89PNG\r\n");
        let svg = converted.assets.get("asset:figure.svg").expect("svg");
        assert!(svg.starts_with(b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox="));
    }

    #[test]
    fn links_to_code_and_local_files_are_dropped() {
        assert_eq!(
            body(
                "<a href='javascript:alert(1)'>a</a> <a href='file:///x'>b</a> <a href='JaVa\nscript:x'>c</a> <a href=other.html>d</a>"
            ),
            "a b c [d](other.html)\n"
        );
    }

    #[test]
    fn links_within_the_page_follow_its_headings() {
        assert_eq!(
            body(
                "<p><a href='#two'>jump</a></p><h2 id=one>Same</h2><h2><a id=two href='#two'>Same</a></h2>"
            ),
            "[jump](#same-1)\n\n## Same\n\n## Same\n"
        );
    }

    #[test]
    fn footnotes_from_every_common_tool() {
        for html in [
            // GitHub and remark
            "<p>Claim<sup><a href='#fn-1' id='ref-1' data-footnote-ref>1</a></sup></p><section class=footnotes data-footnotes><h2 class=sr-only>Footnotes</h2><ol><li id=fn-1><p>Source <a href='#ref-1' class=data-footnote-backref>↩</a></p></li></ol></section>",
            // Pandoc
            "<p>Claim<a href='#fn1' class=footnote-ref id=fnref1 role=doc-noteref><sup>1</sup></a></p><section class=footnotes role=doc-endnotes><hr><ol><li id=fn1><p>Source<a href='#fnref1' class=footnote-back role=doc-backlink>↩︎</a></p></li></ol></section>",
            // Wikipedia
            "<p>Claim<sup class=reference id=cite_ref-1><a href='#cite_note-1'>[1]</a></sup></p><ol class=references><li id=cite_note-1><span class=mw-cite-backlink><b><a href='#cite_ref-1'>^</a></b></span> <span class=reference-text>Source</span></li></ol>",
            // Hand-written, with the number repeated in the note
            "<p>Claim<a name=r1></a><a href='#n1'><sup>1</sup></a></p><p><a name=n1></a><a href='#r1'>[1]</a>. Source</p>",
        ] {
            assert_eq!(body(html), "Claim[^1]\n\n[^1]: Source\n", "{html}");
        }
    }

    #[test]
    fn references_that_nothing_cites_keep_their_numbers() {
        assert_eq!(
            body(
                "<p>Text<sup class=reference><a href=#n2>[2]</a></sup></p><ol class=references>
                 <li id=n1>One</li><li id=n2>Two</li><li id=n3>Three</li></ol>"
            ),
            "Text[^1]\n\n1. One\n\n3) Three\n\n[^1]: Two\n"
        );
    }

    #[test]
    fn arxiv_footnotes_are_read_in_place() {
        assert_eq!(
            body(
                "<p>Name<span class='ltx_note ltx_role_footnote'><sup class=ltx_note_mark>1</sup><span class=ltx_note_outer><span class=ltx_note_content><sup class=ltx_note_mark>1</sup>Equal work.</span></span></span>, B</p>"
            ),
            "Name[^1], B\n\n[^1]: Equal work.\n"
        );
    }

    #[test]
    fn arxiv_equations_are_joined_across_cells() {
        assert_eq!(
            body(
                "<table class='ltx_equation ltx_eqn_table'><tr><td><math alttext='a'></math></td><td><math alttext='=b'></math></td><td><span class='ltx_tag ltx_tag_equation'>(1)</span></td></tr></table>"
            ),
            "$$\na =b \\qquad \\text{(1)}\n$$\n"
        );
    }

    #[test]
    fn callouts_become_alerts() {
        assert_eq!(
            body(
                "<div class='admonition warning'><p class=admonition-title>Warning</p><p>Hot</p></div>
                 <aside class='notecard tip'><h4 class=title>Try this</h4><p>Cool</p></aside>"
            ),
            "> [!WARNING]\n> Hot\n\n> [!TIP] Try this\n> Cool\n"
        );
        for (callout, expected) in [
            // A title that isn't printed, or that shares its line with the text.
            (
                "<aside class='admonition tip'><p class=title aria-hidden=true>Tip</p><p>All of it.</p></aside>",
                "> [!TIP]\n> All of it.\n",
            ),
            (
                "<div class='admonition note'><p><b class=title>Look here</b> All of it.</p></div>",
                "> [!NOTE] Look here\n> All of it.\n",
            ),
        ] {
            assert_eq!(body(callout), expected, "{callout}");
        }
    }

    #[test]
    fn raised_links_elsewhere_stay_links() {
        assert_eq!(
            body(
                "<h2 id=a>A</h2><p>See <sup><a href='#a'>1</a></sup> and <a href='https://e.com'><sup>2</sup></a></p>"
            ),
            "## A\n\nSee [1](#a) and [2](https://e.com)\n"
        );
    }

    #[test]
    fn formulas_keep_their_source() {
        for (html, expected) in [
            (
                "a <span class=katex><span class=katex-mathml><math><semantics><mi>x</mi><annotation encoding='application/x-tex'>x^2</annotation></semantics></math></span><span class=katex-html aria-hidden=true>x2</span></span>",
                "a $x^2$\n",
            ),
            (
                "<span class=mwe-math-element><span class=mwe-math-mathml-inline style='display: none;'><math alttext='{\\displaystyle y}'><mi>y</mi></math></span><img class=mwe-math-fallback-image-inline aria-hidden=true src=y.svg></span>",
                "${\\displaystyle y}$\n",
            ),
            ("<span class='math display'>\\[z\\]</span>", "$$\nz\n$$\n"),
            (
                "<p>a</p><script type='math/tex; mode=display'>w</script>",
                "a\n\n$$\nw\n$$\n",
            ),
            ("<math><mi>a</mi><mo>=</mo><mn>1</mn></math>", "$a = 1$\n"),
        ] {
            let out = body(html);
            assert!(out.starts_with(expected), "{html}\n{out}");
        }
    }

    #[test]
    fn fractions_keep_their_sign() {
        let stacked = |num: &str, den: &str| {
            body(&format!(
                "<p>is <span class=sfrac><span class=tion><span class=num>{num}</span><span class=sr-only>/</span><span class=den>{den}</span></span></span> x</p>"
            ))
        };

        assert_eq!(stacked("1", "2"), "is 1/2 x\n");
        assert_eq!(stacked("n + 2", "2"), "is (n + 2)/2 x\n");
        assert_eq!(
            body(
                "<p><span class=frac>1<span class=sr-only>+</span><span class=num>1</span>&frasl;<span class=den>2</span></span> cups<span class=sr-only>Sign in</span></p>"
            ),
            "1+1\u{2044}2 cups\n"
        );
    }

    #[test]
    fn page_math_delimiters_are_honoured() {
        let page = "<script>MathJax = {tex: {inlineMath: [['$', '$']]}}</script><p>If \\(a\\) and $b$ then $$c$$ done";

        assert_eq!(body(page), "If $a$ and $b$ then\n\n$$\nc\n$$\n\ndone\n");
        assert_eq!(
            body("<p>If \\(a\\) and $b$"),
            "If \\\\(a\\\\) and \\$b\\$\n"
        );
    }

    #[test]
    fn declared_encodings_are_honoured() {
        assert_eq!(
            convert(b"<meta charset='windows-1251'><p>\xcf\xf0\xe8\xe2\xe5\xf2").body,
            "Привет\n"
        );
        assert_eq!(
            convert(b"<meta http-equiv=x content='text/html; charset=shift_jis'><p>\x93\xfa").body,
            "日\n"
        );
    }

    #[test]
    fn hostile_markup_is_survived() {
        let deep = "<div>".repeat(4000) + "deep";
        assert_eq!(body(&deep), "deep\n");
        let quotes = "<blockquote>".repeat(1000) + "deep";
        assert!(body(&quotes).ends_with("deep\n"));
        for html in [
            "",
            "<",
            "<table><tr><td colspan=99999999 rowspan=99999999>x",
            "<a href='#",
            "<ul><ul><ul>",
        ] {
            body(html);
        }
    }
}
