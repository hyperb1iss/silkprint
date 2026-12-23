//! A small block model that every converter fills and one writer turns into
//! Markdown.
//!
//! Converting straight to Markdown strings goes wrong in the same few places
//! for every format: text that happens to look like syntax, emphasis whose
//! edges touch the wrong character, lists that merge. Those rules live here
//! once.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::render::semantics::AnchorCounter;

/// Character formatting. Fields are listed outermost first, the order in
/// which their delimiters nest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Style {
    pub underline: bool,
    pub strike: bool,
    pub mark: bool,
    pub bold: bool,
    pub italic: bool,
    pub sup: bool,
    pub sub: bool,
}

impl Style {
    fn both(self, other: Self) -> Self {
        Self {
            underline: self.underline && other.underline,
            strike: self.strike && other.strike,
            mark: self.mark && other.mark,
            bold: self.bold && other.bold,
            italic: self.italic && other.italic,
            sup: self.sup && other.sup,
            sub: self.sub && other.sub,
        }
    }

    fn delimiters(self) -> Vec<&'static str> {
        [
            (self.underline, "__"),
            (self.strike, "~~"),
            (self.mark, "=="),
            (self.bold, "**"),
            (self.italic, "_"),
            (self.sup, "^"),
            (self.sub, "~"),
        ]
        .into_iter()
        .filter_map(|(on, delimiter)| on.then_some(delimiter))
        .collect()
    }
}

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Link {
    Url(String),
    /// A place in this document, named by the key of a [`Block::Anchor`].
    Internal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Code(String),
    /// Math source, LaTeX or Typst.
    Math(String),
    Image {
        alt: String,
        src: String,
    },
    Footnote(String),
    Break,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub piece: Piece,
    pub style: Style,
    pub link: Option<Link>,
}

impl Run {
    /// Whether nothing would be printed.
    pub fn is_blank(&self) -> bool {
        match &self.piece {
            Piece::Text(text) | Piece::Code(text) | Piece::Math(text) => text.trim().is_empty(),
            Piece::Break => true,
            Piece::Image { .. } | Piece::Footnote(_) => false,
        }
    }
}

/// A line of inline content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inlines(pub Vec<Run>);

impl Inlines {
    pub fn text(text: impl Into<String>) -> Self {
        let mut inlines = Self::default();
        inlines.push(Piece::Text(text.into()), Style::default(), None);
        inlines
    }

    pub fn push(&mut self, piece: Piece, style: Style, link: Option<Link>) {
        self.0.push(Run { piece, style, link });
    }

    /// Whether nothing would be printed.
    pub fn is_blank(&self) -> bool {
        self.0.iter().all(Run::is_blank)
    }

    /// Text without formatting, as a heading outline shows it.
    pub fn plain(&self) -> String {
        let mut out = String::new();
        for run in &self.0 {
            match &run.piece {
                Piece::Text(text) | Piece::Code(text) | Piece::Math(text) => out.push_str(text),
                Piece::Image { alt, .. } => out.push_str(alt),
                Piece::Break => out.push(' '),
                Piece::Footnote(_) => {}
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The part of the text that a heading's anchor is made of.
    fn without_pictures(&self) -> String {
        let runs = self.0.iter();
        let words = runs.filter(|run| !matches!(run.piece, Piece::Image { .. }));
        Self(words.cloned().collect()).plain()
    }

    /// Collapse whitespace the way HTML does, merge runs that share
    /// formatting, and trim both ends.
    fn normalized(&self) -> Vec<Run> {
        let mut runs: Vec<Run> = Vec::new();
        for run in split_edge_whitespace(&self.0) {
            match (runs.last_mut(), &run.piece) {
                (Some(last), Piece::Text(text))
                    if last.style == run.style && last.link == run.link =>
                {
                    if let Piece::Text(previous) = &mut last.piece {
                        previous.push_str(text);
                        continue;
                    }
                }
                _ => {}
            }
            runs.push(run);
        }
        runs
    }
}

fn collapses(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

/// Content, or a gap that takes its formatting from both neighbours.
enum Stretch {
    Solid(Run),
    Space,
    Break,
}

/// Break text into words and the gaps between runs, so that formatting never
/// starts or ends on whitespace, where Markdown would ignore it.
fn split_edge_whitespace(runs: &[Run]) -> Vec<Run> {
    let mut parts: Vec<Stretch> = Vec::new();
    let space = |parts: &mut Vec<Stretch>| {
        if matches!(parts.last(), Some(Stretch::Solid(_))) {
            parts.push(Stretch::Space);
        }
    };
    for run in runs {
        match &run.piece {
            Piece::Text(text) => {
                let text: String = text
                    .chars()
                    .filter(|ch| !matches!(ch, '\u{ad}' | '\u{feff}' | '\0'))
                    .collect();
                let mut words = String::with_capacity(text.len());
                for ch in text.chars() {
                    if !collapses(ch) {
                        words.push(ch);
                    } else if !words.ends_with(' ') {
                        words.push(' ');
                    }
                }
                if words.starts_with(' ') {
                    space(&mut parts);
                }
                let core = words.trim_matches(' ');
                if !core.is_empty() {
                    parts.push(Stretch::Solid(Run {
                        piece: Piece::Text(core.to_string()),
                        ..run.clone()
                    }));
                    if words.ends_with(' ') {
                        space(&mut parts);
                    }
                }
            }
            Piece::Break => {
                if matches!(parts.last(), Some(Stretch::Space)) {
                    parts.pop();
                }
                if !parts.is_empty() {
                    parts.push(Stretch::Break);
                }
            }
            Piece::Code(text) | Piece::Math(text) if text.trim().is_empty() => space(&mut parts),
            _ => parts.push(Stretch::Solid(run.clone())),
        }
    }
    while matches!(parts.last(), Some(Stretch::Space | Stretch::Break)) {
        parts.pop();
    }

    let solid = |part: Option<&Stretch>| match part {
        Some(Stretch::Solid(run)) => Some((run.style, run.link.clone())),
        _ => None,
    };
    let mut out = Vec::with_capacity(parts.len());
    for (idx, part) in parts.iter().enumerate() {
        let before = solid(parts[..idx].last());
        let after = solid(parts.get(idx + 1));
        let gap = |piece| {
            let (style, link) = match (&before, &after) {
                (Some((a, a_link)), Some((b, b_link))) => (
                    a.both(*b),
                    a_link.clone().filter(|link| Some(link) == b_link.as_ref()),
                ),
                _ => (Style::default(), None),
            };
            Run { piece, style, link }
        };
        out.push(match part {
            Stretch::Solid(run) => run.clone(),
            Stretch::Space => gap(Piece::Text(" ".to_string())),
            Stretch::Break => gap(Piece::Break),
        });
    }
    out
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        content: Inlines,
    },
    Paragraph(Inlines),
    Code {
        lang: String,
        text: String,
    },
    /// Math source, LaTeX or Typst, on its own line.
    Math(String),
    Image {
        alt: String,
        src: String,
    },
    Quote(Vec<Block>),
    /// A callout, by GitHub's name for it: note, tip, important, warning, or
    /// caution.
    Alert {
        kind: &'static str,
        /// Heading to show instead of the kind.
        title: String,
        blocks: Vec<Block>,
    },
    List {
        /// First number of an ordered list; `None` for bullets.
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Definition {
        term: Inlines,
        details: Vec<Block>,
    },
    Table {
        aligns: Vec<Align>,
        /// Empty when the source marked no header row.
        header: Vec<Inlines>,
        rows: Vec<Vec<Inlines>>,
    },
    Footnote {
        name: String,
        blocks: Vec<Block>,
    },
    /// The place an internal link points at: whatever comes next.
    Anchor(String),
    /// Markdown to keep as it is.
    Raw(String),
    Rule,
}

impl Block {
    /// The blocks inside this one.
    fn nested(&self) -> Vec<&[Block]> {
        match self {
            Self::Quote(blocks)
            | Self::Alert { blocks, .. }
            | Self::Footnote { blocks, .. }
            | Self::Definition {
                details: blocks, ..
            } => vec![blocks],
            Self::List { items, .. } => items.iter().map(|item| &*item.blocks).collect(),
            _ => Vec::new(),
        }
    }
}

/// The numbers of an ordered list. Markdown reads up to nine digits.
pub fn numbers(start: Option<u64>, len: usize) -> impl Iterator<Item = u64> {
    let len = u64::try_from(len).unwrap_or(u64::MAX);
    let start = start.unwrap_or(1).min(999_999_999_u64.saturating_sub(len));
    start..=start.saturating_add(len)
}

/// A formula on one line, because what follows a line break could be Markdown.
/// Comments go, since they would swallow the lines after them.
fn formula(source: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in source.split(['\n', '\r']) {
        let comment = line.match_indices('%').map(|(at, _)| at).find(|at| {
            line[..*at]
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\\')
                .count()
                % 2
                == 0
        });
        out.extend(line[..comment.unwrap_or(line.len())].split_whitespace());
    }
    out.join(" ")
}

/// A callout's title, which Markdown takes as text except for these two.
fn literal_title(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(title.len());
    for (idx, ch) in title.char_indices() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '&' if opens_entity(&title[idx + 1..]) => out.push_str("&amp;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Containers nested deeper than this are written flat. No real document gets
/// close, and it bounds both recursion and repeated re-indentation.
const MAX_NESTING: usize = 24;

/// Write blocks as a Markdown document.
pub fn to_markdown(blocks: &[Block]) -> String {
    let (anchors, places) = resolve_anchors(blocks);
    let writer = Writer {
        anchors,
        places,
        footnotes: defined_footnotes(blocks),
    };
    let mut out = writer.blocks(blocks, 0);
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Give a name to every place that something links to. Right in front of a
/// heading, that's the one of the heading. Returns the names by key, and the
/// keys of the places that need a mark of their own.
fn resolve_anchors(blocks: &[Block]) -> (HashMap<String, String>, HashSet<String>) {
    let mut found = Anchors::default();
    found.visit(blocks);

    let mut linked = HashSet::new();
    for block in blocks {
        collect_links(block, &mut linked);
    }
    let mut places = HashSet::new();
    for key in found.elsewhere {
        if linked.contains(key.as_str()) && !found.names.contains_key(key) {
            let name = key.rsplit_once('#').map_or(key.as_str(), |(_, name)| name);
            let name = found.counter.next(&format!("at {name}"));
            found.names.insert(key.clone(), name);
            places.insert(key.clone());
        }
    }
    (found.names, places)
}

#[derive(Default)]
struct Anchors<'a> {
    counter: AnchorCounter,
    /// The names of headings, by the keys in front of them.
    names: HashMap<String, String>,
    /// The keys that aren't in front of a heading.
    elsewhere: Vec<&'a String>,
}

impl<'a> Anchors<'a> {
    fn visit(&mut self, blocks: &'a [Block]) {
        let mut waiting: Vec<&String> = Vec::new();
        for block in blocks {
            match block {
                Block::Anchor(key) => waiting.push(key),
                Block::Heading { content, .. } if !content.is_blank() => {
                    let name = self.counter.next(&content.without_pictures());
                    if name.is_empty() {
                        self.elsewhere.append(&mut waiting);
                    }
                    for key in waiting.drain(..) {
                        self.names.insert(key.clone(), name.clone());
                    }
                }
                // Links reach a note by its number.
                Block::Footnote { .. } => {}
                _ => {
                    self.elsewhere.append(&mut waiting);
                    for blocks in block.nested() {
                        self.visit(blocks);
                    }
                }
            }
        }
        self.elsewhere.append(&mut waiting);
    }
}

/// The keys that links lead to. One into a file also counts for the file.
fn collect_links<'a>(block: &'a Block, out: &mut HashSet<&'a str>) {
    let mut lines: Vec<&Inlines> = Vec::new();
    match block {
        Block::Heading { content, .. } | Block::Paragraph(content) => lines.push(content),
        Block::Definition { term, .. } => lines.push(term),
        Block::Table { header, rows, .. } => lines.extend(rows.iter().flatten().chain(header)),
        _ => {}
    }
    for run in lines.into_iter().flat_map(|line| &line.0) {
        if let Some(Link::Internal(key)) = &run.link {
            out.insert(key);
            out.extend(key.split_once('#').map(|(file, _)| file));
        }
    }
    for block in block.nested().into_iter().flatten() {
        collect_links(block, out);
    }
}

/// Whether a mark can go on the same line as the start of a block.
fn opens_with_text(block: &Block) -> bool {
    let (Block::Paragraph(line) | Block::Definition { term: line, .. }) = block else {
        return false;
    };
    let mut runs = line.0.iter().filter(|run| !run.is_blank());
    runs.next()
        .is_some_and(|run| matches!(run.piece, Piece::Text(_) | Piece::Code(_)))
}

fn defined_footnotes(blocks: &[Block]) -> HashSet<String> {
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Footnote { name, blocks } if !blocks.is_empty() => Some(name.clone()),
            _ => None,
        })
        .collect()
}

struct Writer {
    /// What links to each key of an anchor lead to.
    anchors: HashMap<String, String>,
    /// The keys among them that aren't those of headings.
    places: HashSet<String>,
    footnotes: HashSet<String>,
}

impl Writer {
    fn blocks(&self, blocks: &[Block], depth: usize) -> String {
        let mut out = String::new();
        // Neighbouring lists merge unless their markers differ.
        let mut alternate = false;
        let mut previous_list: Option<bool> = None;
        let mut places = String::new();
        for block in blocks {
            if let Block::Anchor(key) = block {
                places.push_str(&self.place(key));
                continue;
            }
            let list = match block {
                Block::List { start, .. } => Some(start.is_some()),
                _ => None,
            };
            let clashes = list.is_some() && list == previous_list;
            let written = self.block(block, depth, clashes && !alternate);
            if written.is_empty() {
                continue;
            }
            alternate = clashes && !alternate;
            previous_list = list;
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            if !places.is_empty() {
                out.push_str(&places);
                places.clear();
                if !opens_with_text(block) {
                    out.push_str("\n\n");
                }
            }
            out.push_str(&written);
        }
        if !places.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&places);
        }
        out
    }

    /// What marks a place that something links to.
    fn place(&self, key: &str) -> String {
        let name = self.anchors.get(key).filter(|_| self.places.contains(key));
        name.map_or_else(String::new, |name| format!("<a id=\"{name}\"></a>"))
    }

    fn block(&self, block: &Block, depth: usize, alternate_marker: bool) -> String {
        match block {
            Block::Heading { level, content } => {
                // A heading is one line. As spaces, breaks collapse with the
                // whitespace around them.
                let mut content = content.clone();
                for run in &mut content.0 {
                    if run.piece == Piece::Break {
                        run.piece = Piece::Text(" ".to_string());
                    }
                }
                let text = self.inlines(&content, Context::Heading);
                if text.is_empty() {
                    return text;
                }
                format!("{} {text}", "#".repeat(usize::from((*level).clamp(1, 6))))
            }
            Block::Paragraph(content) => self.inlines(content, Context::Paragraph),
            Block::Code { lang, text } => fence(lang, text),
            Block::Math(source) if source.contains('$') => fence("latex", source.trim()),
            Block::Math(source) => {
                let source = formula(source);
                match source.chars().next() {
                    None => source,
                    Some(ch) if ch.is_alphabetic() || matches!(ch, '\\' | '(' | '{') => {
                        format!("$$\n{source}\n$$")
                    }
                    // On a line of its own, it could start a list or a title.
                    Some(_) => format!("$$ {source} $$"),
                }
            }
            Block::Image { alt, src } => image(alt, src),
            Block::Quote(blocks) if depth >= MAX_NESTING => self.blocks(blocks, depth),
            Block::Quote(blocks) => prefix_lines(&self.blocks(blocks, depth + 1), "> ", "> "),
            // Only recognised at the top level.
            Block::Alert { title, blocks, .. } if depth > 0 => {
                let mut heading = Inlines::text(title);
                for run in &mut heading.0 {
                    run.style.bold = true;
                }
                let mut quoted = vec![Block::Paragraph(heading)];
                quoted.extend(blocks.iter().cloned());
                self.block(&Block::Quote(quoted), depth, false)
            }
            Block::Alert {
                kind,
                title,
                blocks,
            } => {
                let title = literal_title(title);
                let named = title.to_lowercase().trim_end_matches(':') == *kind;
                let title = if named {
                    String::new()
                } else {
                    format!(" {title}")
                };
                let body = self.blocks(blocks, depth + 1);
                let opening = format!("[!{}]{title}", kind.to_uppercase());
                prefix_lines(&format!("{}\n{body}", opening.trim_end()), "> ", "> ")
            }
            Block::List { items, .. } if depth >= MAX_NESTING => {
                let texts: Vec<_> = items
                    .iter()
                    .map(|item| self.blocks(&item.blocks, depth))
                    .filter(|text| !text.is_empty())
                    .collect();
                texts.join("\n\n")
            }
            Block::List { start, items } => self.list(*start, items, depth, alternate_marker),
            Block::Definition { term, details } => {
                let term = self.inlines(term, Context::Paragraph);
                let details = self.blocks(details, depth + 1);
                match (term.is_empty(), details.is_empty()) {
                    (true, _) => details,
                    (false, true) => term,
                    (false, false) => {
                        format!("{term}\n\n{}", prefix_lines(&details, ": ", "  "))
                    }
                }
            }
            Block::Table {
                aligns,
                header,
                rows,
            } => self.table(aligns, header, rows),
            Block::Footnote { name, blocks } => {
                let body = self.blocks(blocks, depth + 1);
                if body.is_empty() {
                    return body;
                }
                prefix_lines(&body, &format!("[^{name}]: "), "    ")
            }
            Block::Anchor(_) => String::new(),
            Block::Raw(markdown) => markdown.trim_matches('\n').to_string(),
            // `---` would open front matter at the top of a document.
            Block::Rule => "***".to_string(),
        }
    }

    fn list(
        &self,
        start: Option<u64>,
        items: &[ListItem],
        depth: usize,
        alternate_marker: bool,
    ) -> String {
        let mut bodies: Vec<(String, bool)> = items
            .iter()
            .map(|item| {
                let (mut body, tight) = self.item(&item.blocks, depth);
                if let Some(checked) = item.checked {
                    body.insert_str(0, if checked { "[x] " } else { "[ ] " });
                }
                (body, tight)
            })
            .collect();
        // An empty item still counts, so the ones after it keep their numbers.
        let is_empty = |(body, _): &(String, bool)| body.trim().is_empty();
        let end = bodies.iter().rposition(|body| !is_empty(body));
        bodies.truncate(end.map_or(0, |last| last + 1));
        bodies.retain(|body| start.is_some() || !is_empty(body));
        let separator = if bodies.iter().all(|(_, tight)| *tight) {
            "\n"
        } else {
            "\n\n"
        };
        let lines: Vec<String> = numbers(start, bodies.len())
            .zip(&bodies)
            .map(|(number, (body, _))| {
                let marker = match (start.is_some(), alternate_marker) {
                    (true, false) => format!("{number}. "),
                    (true, true) => format!("{number}) "),
                    (false, false) => "- ".to_string(),
                    (false, true) => "* ".to_string(),
                };
                prefix_lines(body, &marker, &" ".repeat(marker.len()))
            })
            .collect();
        lines.join(separator)
    }

    /// An item's text, and whether it may sit in a tight list.
    fn item(&self, blocks: &[Block], depth: usize) -> (String, bool) {
        let visible: Vec<&Block> = blocks
            .iter()
            .filter(|block| !matches!(block, Block::Anchor(_)))
            .collect();
        // A bullet list may follow its paragraph directly; a numbered one only
        // when it starts at 1.
        if let [Block::Paragraph(text), nested @ Block::List { start, .. }] = visible.as_slice()
            && matches!(start, None | Some(1))
        {
            let places = blocks.iter().filter_map(|block| match block {
                Block::Anchor(key) => Some(self.place(key)),
                _ => None,
            });
            let text = places.collect::<String>() + &self.inlines(text, Context::Paragraph);
            let nested = self.block(nested, depth + 1, false);
            let gap = if text.is_empty() || nested.is_empty() {
                ""
            } else {
                "\n"
            };
            let tight = !nested.contains("\n\n");
            return (format!("{text}{gap}{nested}"), tight);
        }
        (self.blocks(blocks, depth + 1), visible.len() <= 1)
    }

    fn table(&self, aligns: &[Align], header: &[Inlines], rows: &[Vec<Inlines>]) -> String {
        let width = rows
            .iter()
            .map(Vec::len)
            .chain([header.len()])
            .max()
            .unwrap_or(0);
        if width == 0 {
            return String::new();
        }
        let line = |cells: &[Inlines]| {
            let mut out = String::from("|");
            for idx in 0..width {
                let text = cells
                    .get(idx)
                    .map(|cell| self.inlines(cell, Context::Cell))
                    .unwrap_or_default();
                let _ = write!(out, " {text} |");
            }
            out
        };
        let mut rule = String::from("|");
        for idx in 0..width {
            rule.push_str(match aligns.get(idx).copied().unwrap_or_default() {
                Align::None => " --- |",
                Align::Left => " :-- |",
                Align::Center => " :-: |",
                Align::Right => " --: |",
            });
        }
        let mut lines = vec![line(header), rule];
        lines.extend(rows.iter().map(|row| line(row)));
        lines.join("\n")
    }

    fn inlines(&self, inlines: &Inlines, context: Context) -> String {
        let mut parts = Vec::new();
        let mut open: Vec<&'static str> = Vec::new();
        let mut link: Option<String> = None;
        for mut run in inlines.normalized() {
            if matches!(&run.piece, Piece::Footnote(name) if !self.footnotes.contains(name)) {
                continue;
            }
            let next_link = match &run.piece {
                Piece::Footnote(_) => None,
                _ => run.link.as_ref().and_then(|link| self.href(link)),
            };
            // Comrak reads `^` as plain text between brackets.
            run.style.sup &= next_link.is_none();
            let wanted = run.style.delimiters();
            let link_changes = link != next_link;
            let shared = if link_changes {
                0
            } else {
                open.iter().zip(&wanted).take_while(|(a, b)| a == b).count()
            };
            for delimiter in open.drain(shared..).rev() {
                parts.push(Part::Close(delimiter));
            }
            if link_changes {
                if let Some(url) = link.take() {
                    parts.push(Part::Syntax(format!("]({})", destination(&url))));
                }
                if next_link.is_some() {
                    parts.push(Part::Syntax("[".to_string()));
                }
                link = next_link;
            }
            for delimiter in &wanted[shared..] {
                parts.push(Part::Open(delimiter));
                open.push(delimiter);
            }
            parts.push(piece_part(&run.piece, context));
        }
        for delimiter in open.drain(..).rev() {
            parts.push(Part::Close(delimiter));
        }
        if let Some(url) = link {
            parts.push(Part::Syntax(format!("]({})", destination(&url))));
        }
        join_parts(parts)
    }

    fn href(&self, link: &Link) -> Option<String> {
        match link {
            Link::Url(url) => Some(url.clone()),
            Link::Internal(key) => {
                // A link into a file still reaches the file when the exact
                // place is gone.
                let file = || self.anchors.get(key.split_once('#')?.0);
                let slug = self.anchors.get(key).or_else(file)?;
                Some(format!("#{slug}"))
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    Paragraph,
    Heading,
    Cell,
}

/// One stretch of a line. Text stays unescaped until its neighbours are known.
enum Part {
    Text {
        text: String,
        /// Write the first or last character as a character reference.
        reference: Edges,
    },
    /// Finished Markdown.
    Syntax(String),
    Open(&'static str),
    Close(&'static str),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Edges {
    first: bool,
    last: bool,
}

impl Part {
    fn text(text: String) -> Self {
        Self::Text {
            text,
            reference: Edges::default(),
        }
    }

    /// First character as Markdown will see it.
    fn first_char(&self) -> Option<char> {
        match self {
            Self::Text { text, reference } => {
                let only = text.chars().nth(1).is_none();
                if reference.first || (only && reference.last) {
                    return Some('&');
                }
                text.chars().next()
            }
            Self::Syntax(text) => text.chars().next(),
            Self::Open(delimiter) | Self::Close(delimiter) => delimiter.chars().next(),
        }
    }

    /// Last character as Markdown will see it.
    fn last_char(&self) -> Option<char> {
        match self {
            Self::Text { text, reference } => {
                let only = text.chars().nth(1).is_none();
                if reference.last || (only && reference.first) {
                    return Some(';');
                }
                text.chars().next_back()
            }
            Self::Syntax(text) => text.chars().next_back(),
            Self::Open(delimiter) | Self::Close(delimiter) => delimiter.chars().next_back(),
        }
    }

    fn is_delimiter(&self) -> bool {
        matches!(self, Self::Open(_) | Self::Close(_))
    }
}

fn piece_part(piece: &Piece, context: Context) -> Part {
    let guard_pipes = |text: String| match context {
        Context::Cell => text.replace('|', "\\|"),
        _ => text,
    };
    Part::Syntax(match piece {
        Piece::Text(text) => return Part::text(text.clone()),
        Piece::Code(code) => guard_pipes(code_span(code)),
        // A dollar sign inside would end the formula early.
        Piece::Math(source) if source.contains('$') => guard_pipes(code_span(source)),
        Piece::Math(source) => guard_pipes(format!("${}$", formula(source))),
        Piece::Image { alt, src } => image(alt, src),
        Piece::Footnote(name) => format!("[^{name}]"),
        Piece::Break => match context {
            Context::Paragraph => "\\\n",
            Context::Heading => " ",
            Context::Cell => "<br/>",
        }
        .to_string(),
    })
}

/// Assemble a line, making every delimiter open and close where intended.
///
/// `CommonMark` decides whether `**` opens or closes by looking at the
/// characters on both sides, and refuses cases like `a**(b)**c`. Writing the
/// outer neighbour as a character reference turns it into punctuation, which
/// always satisfies the rule and reads back as the same letter.
fn join_parts(parts: Vec<Part>) -> String {
    let mut parts = separate_lookalike_delimiters(parts);
    // A reference changes what the next delimiter over sees, so settle.
    let mut settled = false;
    while !settled {
        settled = true;
        for idx in 0..parts.len() {
            let wanted = wanted_references(&parts, idx);
            if let (Part::Text { reference, .. }, Some(wanted)) = (&mut parts[idx], wanted)
                && *reference != wanted
            {
                *reference = wanted;
                settled = false;
            }
        }
    }

    let mut out = String::new();
    for part in &parts {
        match part {
            Part::Text { text, reference } => write_text(text, *reference, &mut out),
            Part::Syntax(syntax) => out.push_str(syntax),
            Part::Open(delimiter) | Part::Close(delimiter) => out.push_str(delimiter),
        }
    }
    out
}

/// Which ends of a text part have to be written as character references. An
/// end that already is one stays one.
fn wanted_references(parts: &[Part], idx: usize) -> Option<Edges> {
    let Part::Text { text, reference } = &parts[idx] else {
        return None;
    };
    let earlier = |back: usize| idx.checked_sub(back).and_then(|idx| parts.get(idx));
    let first = match earlier(1) {
        Some(Part::Close(delimiter)) => {
            let inner = earlier(2).and_then(Part::last_char);
            needs_reference(text.chars().next(), inner, delimiter)
        }
        // A no-break space would keep the delimiter from opening.
        Some(Part::Open(_)) => text.starts_with(char::is_whitespace),
        // A digit right after `$x$` stops it from being math.
        Some(Part::Syntax(syntax)) => {
            syntax.ends_with('$') && text.starts_with(|ch: char| ch.is_ascii_digit())
        }
        _ => false,
    };
    let last = match parts.get(idx + 1) {
        Some(Part::Open(delimiter)) => {
            let inner = parts.get(idx + 2).and_then(Part::first_char);
            needs_reference(text.chars().next_back(), inner, delimiter)
        }
        Some(Part::Close(_)) => text.ends_with(char::is_whitespace),
        // `!` in front of a link would make it an image.
        Some(Part::Syntax(syntax)) => text.ends_with('!') && syntax.starts_with('['),
        _ => false,
    };
    Some(Edges {
        first: first || reference.first,
        last: last || reference.last,
    })
}

/// Put an invisible character between delimiters that misread each other when
/// they touch: two of the same character join into one longer run, and comrak
/// looks straight through `~` and `=` when it checks a neighbour.
fn separate_lookalike_delimiters(parts: Vec<Part>) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::with_capacity(parts.len());
    for part in parts {
        let clash = match (out.last(), &part) {
            (Some(last), part) if last.is_delimiter() && part.is_delimiter() => {
                let (left, right) = (last.last_char(), part.first_char());
                left == right || [left, right].iter().any(|ch| matches!(ch, Some('~' | '=')))
            }
            _ => false,
        };
        if clash {
            out.push(Part::Syntax("&#8203;".to_string()));
        }
        out.push(part);
    }
    out
}

/// Whether `outer`, sitting next to a delimiter, would stop it from working.
fn needs_reference(outer: Option<char>, inner: Option<char>, delimiter: &str) -> bool {
    let Some(outer) = outer else {
        return false;
    };
    let harmless = outer.is_whitespace() || outer.is_ascii_punctuation();
    !harmless && (delimiter.starts_with('_') || !inner.is_some_and(char::is_alphanumeric))
}

fn write_text(text: &str, reference: Edges, out: &mut String) {
    let mut text = text;
    if reference.first
        && let Some(ch) = text.chars().next()
    {
        let _ = write!(out, "&#{};", u32::from(ch));
        text = &text[ch.len_utf8()..];
    }
    match text.chars().next_back() {
        Some(ch) if reference.last => {
            escape_text(&text[..text.len() - ch.len_utf8()], out);
            let _ = write!(out, "&#{};", u32::from(ch));
        }
        _ => escape_text(text, out),
    }
}

/// Escape text so Markdown reads it back unchanged.
fn escape_text(text: &str, out: &mut String) {
    let line_start = out.is_empty() || out.ends_with('\n');
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let mut previous = out.chars().next_back();
    for (idx, ch) in text.char_indices() {
        let rest = &text[idx + ch.len_utf8()..];
        let next = rest.chars().next();
        let leads = line_start && idx == 0;
        let ends_word = next.is_none_or(char::is_whitespace);
        let escape = match ch {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '$' | '~' | '^' | '|' => true,
            '>' | '-' | '+' => leads,
            '=' => idx == 0 || next.is_none_or(|ch| ch == '=') || previous == Some('='),
            '#' => leads || !next.is_some_and(char::is_alphanumeric),
            '&' => opens_entity(rest),
            ':' => (leads && ends_word) || rest.starts_with("//") || opens_shortcode(rest),
            // A bare `www.` would turn into a link the source never had.
            '.' if text[..idx].ends_with("www") => true,
            '.' | ')' => line_start && digits > 0 && idx == digits && ends_word,
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(ch);
        previous = Some(ch);
    }
}

fn opens_entity(rest: &str) -> bool {
    let name = rest.trim_start_matches('#');
    let end = name.bytes().take_while(u8::is_ascii_alphanumeric).count();
    end > 0 && name[end..].starts_with(';')
}

fn opens_shortcode(rest: &str) -> bool {
    let end = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-'))
        .count();
    end > 0 && rest[end..].starts_with(':')
}

fn code_span(code: &str) -> String {
    let code: String = code
        .chars()
        .filter(|ch| *ch != '\0')
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let ticks = "`".repeat(longest_run(&code, '`') + 1);
    let edge = |ch: char| ch == '`' || ch == ' ';
    if code.starts_with(edge) || code.ends_with(edge) {
        format!("{ticks} {code} {ticks}")
    } else {
        format!("{ticks}{code}{ticks}")
    }
}

fn image(alt: &str, src: &str) -> String {
    let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::from("![");
    escape_text(&alt, &mut out);
    let _ = write!(out, "]({})", destination(src));
    out
}

/// Write a link destination, wrapping it when it holds characters that would
/// end it early.
fn destination(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    let mut wrap = url.is_empty();
    for (idx, ch) in url.char_indices() {
        match ch {
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '|' => out.push_str("%7C"),
            '\\' => out.push_str("%5C"),
            '&' if opens_entity(&url[idx + 1..]) => out.push_str("&amp;"),
            _ if ch.is_control() => {}
            _ => {
                wrap |= ch.is_whitespace() || matches!(ch, '(' | ')');
                out.push(ch);
            }
        }
    }
    if wrap { format!("<{out}>") } else { out }
}

/// Wrap text in a code fence longer than any run of backticks inside it.
pub fn fence(lang: &str, text: &str) -> String {
    let ticks = "`".repeat(longest_run(text, '`').max(2) + 1);
    let lang: String = lang
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '`')
        .collect();
    let text = text.strip_suffix('\n').unwrap_or(text).replace('\0', "");
    // To Markdown a lone carriage return ends a line as well.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    format!("{ticks}{lang}\n{text}\n{ticks}")
}

fn longest_run(text: &str, wanted: char) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for ch in text.chars() {
        current = if ch == wanted { current + 1 } else { 0 };
        longest = longest.max(current);
    }
    longest
}

fn prefix_lines(text: &str, first: &str, rest: &str) -> String {
    let mut out = String::with_capacity(text.len() + first.len());
    for (idx, line) in text.split('\n').enumerate() {
        let prefix = if idx == 0 { first } else { rest };
        if idx > 0 {
            out.push('\n');
        }
        if line.is_empty() {
            out.push_str(prefix.trim_end());
        } else {
            out.push_str(prefix);
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use comrak::nodes::{AstNode, NodeValue};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::render::markdown::tests::mistake_in;

    const PLAIN: Style = Style {
        underline: false,
        strike: false,
        mark: false,
        bold: false,
        italic: false,
        sup: false,
        sub: false,
    };

    fn paragraph(inlines: Inlines) -> String {
        to_markdown(&[Block::Paragraph(inlines)])
    }

    /// Each printed character with the formatting comrak gave it.
    fn read_back(markdown: &str) -> Vec<String> {
        fn visit<'a>(
            node: &'a AstNode<'a>,
            mut style: Style,
            mut link: Option<String>,
            out: &mut Vec<(char, Style, Option<String>)>,
        ) {
            match &node.data.borrow().value {
                NodeValue::Text(text) => out.extend(
                    text.chars()
                        .filter(|ch| *ch != '\u{200b}')
                        .map(|ch| (ch, style, link.clone())),
                ),
                NodeValue::Strong(_) => style.bold = true,
                NodeValue::Emph(_) => style.italic = true,
                NodeValue::Underline => style.underline = true,
                NodeValue::Strikethrough(_) => style.strike = true,
                NodeValue::Highlight => style.mark = true,
                NodeValue::Superscript => style.sup = true,
                NodeValue::Subscript => style.sub = true,
                NodeValue::Link(target) => link = Some(target.url.clone()),
                NodeValue::Document | NodeValue::Paragraph => {}
                other => panic!("unexpected node {other:?} in {node:?}"),
            }
            for child in node.children() {
                visit(child, style, link.clone(), out);
            }
        }

        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, markdown);
        let mut out = Vec::new();
        visit(root, PLAIN, None, &mut out);
        describe(out)
    }

    fn describe(chars: Vec<(char, Style, Option<String>)>) -> Vec<String> {
        chars
            .into_iter()
            .map(|(ch, style, link)| {
                format!(
                    "{ch} {} {}",
                    style.delimiters().concat(),
                    link.unwrap_or_default()
                )
            })
            .collect()
    }

    fn intended(inlines: &Inlines) -> Vec<String> {
        let chars = inlines
            .normalized()
            .iter()
            .flat_map(|run| {
                let Piece::Text(text) = &run.piece else {
                    panic!("text only");
                };
                let link = run.link.as_ref().map(|link| match link {
                    Link::Url(url) | Link::Internal(url) => url.clone(),
                });
                let style = Style {
                    sup: run.style.sup && link.is_none(),
                    ..run.style
                };
                text.chars()
                    .map(move |ch| (ch, style, link.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        describe(chars)
    }

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(self.0 >> 40).expect("fits") % sides
        }
    }

    #[test]
    fn any_mix_of_text_and_formatting_reads_back_unchanged() {
        const TEXTS: &[&str] = &[
            "word",
            " ",
            "(x)",
            "a b",
            "\"q\"",
            "*",
            "_",
            "__init__",
            "~",
            "^",
            "=",
            "==",
            "$5",
            "`",
            "[a](b)",
            "![",
            "!",
            "<b>",
            "&amp;",
            "&",
            ":smile:",
            "1. ",
            "2)",
            "- ",
            "# ",
            "#",
            "> ",
            "https://x.io/a_b",
            "www.x.io",
            "\\",
            "|",
            "9",
            "\u{201c}curly\u{201d}",
            "\u{a0}",
            "é",
            "漢字",
            ": ",
            "+ ",
            "[^1]",
            "---",
            "...",
            "~~~",
            "[[w]]",
            "€",
        ];
        let mut dice = Dice(0x7_7777);
        for round in 0..5000 {
            let mut inlines = Inlines::default();
            for _ in 0..=dice.roll(6) {
                let text = TEXTS[dice.roll(TEXTS.len())];
                let mut style = PLAIN;
                match dice.roll(12) {
                    0 | 1 => style.bold = true,
                    2 | 3 => style.italic = true,
                    4 => (style.bold, style.italic) = (true, true),
                    5 => style.underline = true,
                    6 => style.strike = true,
                    7 => style.mark = true,
                    8 => style.sup = true,
                    9 => style.sub = true,
                    _ => {}
                }
                let link = (dice.roll(5) == 0)
                    .then(|| Link::Url(format!("https://e.com/{}", dice.roll(3))));
                inlines.push(Piece::Text(text.to_string()), style, link);
            }
            if inlines.is_blank() {
                continue;
            }
            let markdown = paragraph(inlines.clone());
            assert_eq!(
                read_back(&markdown),
                intended(&inlines),
                "round {round}: {markdown}"
            );
        }
    }

    /// One document for a line of content, with the line in every place a
    /// converter can put it.
    fn everywhere(line: &Inlines) -> Vec<Block> {
        let paragraph = || vec![Block::Paragraph(line.clone())];
        let item = |checked, blocks| ListItem { checked, blocks };
        let table = |header, rows| Block::Table {
            aligns: vec![Align::None, Align::Center],
            header,
            rows,
        };
        let row = || vec![line.clone(), line.clone()];
        vec![
            Block::Paragraph(line.clone()),
            Block::Heading {
                level: 2,
                content: line.clone(),
            },
            Block::List {
                start: None,
                items: vec![
                    item(None, [paragraph(), paragraph()].concat()),
                    item(Some(true), paragraph()),
                ],
            },
            Block::List {
                start: Some(3),
                items: vec![item(None, vec![Block::Quote(paragraph())])],
            },
            Block::Alert {
                kind: "note",
                title: line.plain(),
                blocks: paragraph(),
            },
            Block::Definition {
                term: line.clone(),
                details: [paragraph(), paragraph()].concat(),
            },
            table(row(), vec![row()]),
            table(Vec::new(), vec![row()]),
            Block::Image {
                alt: line.plain(),
                src: "pic.png".to_string(),
            },
            Block::Code {
                lang: line.plain(),
                text: line.plain(),
            },
            Block::Footnote {
                name: "f".to_string(),
                blocks: paragraph(),
            },
        ]
    }

    /// Reading back right is not enough: the same line still has to become
    /// Typst that hides nothing and runs nothing.
    #[test]
    fn no_pair_of_pieces_goes_wrong_in_the_pdf() {
        const TEXTS: &[&str] = &[
            "a",
            "1. b",
            "- b",
            "/",
            "*/",
            "`",
            ";",
            ".evil",
            "(evil())",
            "[evil()]",
            "#evil()",
            "$#evil()$",
            "= x",
            "\\",
        ];
        let styles = [
            PLAIN,
            Style {
                bold: true,
                ..PLAIN
            },
            Style { sup: true, ..PLAIN },
        ];
        let target = Some(Link::Url("https://e.com/\")#evil()".to_string()));
        let image = |src: &str| Piece::Image {
            alt: "#evil()".to_string(),
            src: src.to_string(),
        };

        let mut runs = Vec::new();
        for text in TEXTS {
            let piece = Piece::Text((*text).to_string());
            for style in styles {
                runs.push((piece.clone(), style, None));
            }
            runs.push((piece, PLAIN, target.clone()));
        }
        for piece in [
            Piece::Text(" ".to_string()),
            Piece::Code("`*/ #evil()".to_string()),
            Piece::Math("x_{1}".to_string()),
            Piece::Math("#evil()".to_string()),
            image("pic.png"),
            image("gone.png"),
            Piece::Footnote("f".to_string()),
            Piece::Break,
        ] {
            runs.push((piece, PLAIN, None));
        }

        for (first, style, link) in &runs {
            for (second, next_style, next_link) in &runs {
                let mut line = Inlines::default();
                line.push(first.clone(), *style, link.clone());
                line.push(second.clone(), *next_style, next_link.clone());
                let markdown = to_markdown(&everywhere(&line));
                assert_eq!(mistake_in(&markdown), None, "from {markdown}");
            }
        }
    }

    /// Block structure as comrak sees it, one indented line per node.
    fn outline(markdown: &str) -> String {
        fn visit<'a>(node: &'a AstNode<'a>, depth: usize, out: &mut String) {
            let label = match &node.data.borrow().value {
                NodeValue::Document => "document".to_string(),
                NodeValue::Text(text) => format!("{text:?}"),
                NodeValue::List(list) => format!("list {:?} tight={}", list.list_type, list.tight),
                NodeValue::Item(item) => format!("item {}", item.start),
                NodeValue::TaskItem(task) => format!("task {}", task.symbol.is_some()),
                NodeValue::CodeBlock(code) => format!("code {} {:?}", code.info, code.literal),
                NodeValue::Heading(heading) => format!("h{}", heading.level),
                NodeValue::Image(image) => format!("image {}", image.url),
                NodeValue::Math(math) => format!("math {:?}", math.literal),
                NodeValue::FootnoteDefinition(def) => format!("note {}", def.name),
                NodeValue::FootnoteReference(reference) => {
                    format!("noteref {}", reference.name)
                }
                other => format!("{other:?}")
                    .split(['(', ' '])
                    .next()
                    .unwrap_or_default()
                    .to_lowercase(),
            };
            let _ = writeln!(out, "{}{label}", "  ".repeat(depth));
            for child in node.children() {
                visit(child, depth + 1, out);
            }
        }

        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, markdown);
        let mut out = String::new();
        for child in root.children() {
            visit(child, 0, &mut out);
        }
        out
    }

    fn para(text: &str) -> Block {
        Block::Paragraph(Inlines::text(text))
    }

    fn item(blocks: Vec<Block>) -> ListItem {
        ListItem {
            checked: None,
            blocks,
        }
    }

    #[test]
    fn code_fences_outlast_the_backticks_inside_them() {
        let code = "a\n```\nb\n````\n";
        let markdown = to_markdown(&[Block::Code {
            lang: "md".to_string(),
            text: code.to_string(),
        }]);

        assert_eq!(outline(&markdown), format!("code md {code:?}\n"));
    }

    #[test]
    fn code_spans_keep_backticks_and_edge_spaces() {
        for code in ["a`b", "`", " x ", "``y``", "a | b"] {
            let mut inlines = Inlines::default();
            inlines.push(Piece::Code(code.to_string()), PLAIN, None);
            let markdown = paragraph(inlines);
            let arena = comrak::Arena::new();
            let root = crate::render::markdown::parse(&arena, &markdown);
            let literal = root
                .descendants()
                .find_map(|node| match &node.data.borrow().value {
                    NodeValue::Code(code) => Some(code.literal.clone()),
                    _ => None,
                });
            assert_eq!(literal.as_deref(), Some(code), "{markdown}");
        }
    }

    #[test]
    fn nested_lists_keep_their_shape() {
        let nested = Block::List {
            start: Some(3),
            items: vec![item(vec![para("three")]), item(vec![para("four")])],
        };
        let list = Block::List {
            start: None,
            items: vec![
                item(vec![para("one"), nested]),
                item(vec![
                    para("two"),
                    Block::Code {
                        lang: String::new(),
                        text: "x\n\ny".to_string(),
                    },
                ]),
            ],
        };

        assert_eq!(
            outline(&to_markdown(&[list])),
            "list Bullet tight=false\n  item 1\n    paragraph\n      \"one\"\n    list Ordered tight=true\n      item 3\n        paragraph\n          \"three\"\n      item 4\n        paragraph\n          \"four\"\n  item 1\n    paragraph\n      \"two\"\n    code  \"x\\n\\ny\\n\"\n"
        );
    }

    #[test]
    fn neighbouring_lists_stay_separate() {
        let list = |text| Block::List {
            start: None,
            items: vec![item(vec![para(text)])],
        };
        let markdown = to_markdown(&[list("a"), list("b"), list("c")]);

        assert_eq!(outline(&markdown).matches("list Bullet").count(), 3);
    }

    #[test]
    fn task_items_and_definitions_parse_as_such() {
        let tasks = Block::List {
            start: None,
            items: vec![
                ListItem {
                    checked: Some(true),
                    blocks: vec![para("done")],
                },
                ListItem {
                    checked: Some(false),
                    blocks: vec![para("open")],
                },
            ],
        };
        let definition = Block::Definition {
            term: Inlines::text("term"),
            details: vec![para("first"), para("second")],
        };
        let shape = outline(&to_markdown(&[tasks, definition, para("after")]));

        assert!(shape.contains("task true"), "{shape}");
        assert!(shape.contains("task false"), "{shape}");
        assert!(
            shape.contains("descriptiondetails\n      paragraph\n        \"first\"\n      paragraph\n        \"second\"\n"),
            "{shape}"
        );
        assert!(shape.ends_with("paragraph\n  \"after\"\n"), "{shape}");
    }

    #[test]
    fn line_breaks_in_headings_become_one_space() {
        let mut content = Inlines::text("One ");
        content.push(Piece::Break, PLAIN, None);
        content.push(Piece::Break, PLAIN, None);
        content.push(Piece::Text(" Two".to_string()), PLAIN, None);

        let markdown = to_markdown(&[Block::Heading { level: 2, content }]);

        assert_eq!(markdown, "## One Two\n");
    }

    #[test]
    fn table_cells_survive_pipes_and_line_breaks() {
        let mut cell = Inlines::text("a | b");
        cell.push(Piece::Break, PLAIN, None);
        cell.push(Piece::Code("x | y".to_string()), PLAIN, None);
        let markdown = to_markdown(&[Block::Table {
            aligns: vec![Align::Right],
            header: Vec::new(),
            rows: vec![vec![cell, Inlines::text("second")]],
        }]);

        assert_eq!(
            markdown,
            "|  |  |\n| --: | --- |\n| a \\| b<br/>`x \\| y` | second |\n"
        );
        assert!(outline(&markdown).starts_with("table"));
    }

    #[test]
    fn internal_links_lead_to_the_exact_place() {
        let anchor = |key: &str| Block::Anchor(key.to_string());
        let item = |blocks| ListItem {
            blocks,
            ..ListItem::default()
        };
        let mut links = Inlines::default();
        for key in [
            "next",
            "inside",
            "title",
            "f.html#Item 2",
            "g.html#gone",
            "code",
            "gone",
        ] {
            let link = Some(Link::Internal(key.to_string()));
            links.push(Piece::Text(key.to_string()), PLAIN, link);
            links.push(Piece::Text(" ".to_string()), PLAIN, None);
        }
        let markdown = to_markdown(&[
            Block::Paragraph(links),
            Block::Anchor("next".to_string()),
            Block::Heading {
                level: 2,
                content: Inlines::text("Part One"),
            },
            para("text"),
            Block::Heading {
                level: 2,
                content: Inlines::text("Part One"),
            },
            Block::Quote(vec![
                anchor("inside"),
                para("deep"),
                anchor("title"),
                Block::Heading {
                    level: 3,
                    content: Inlines::text("Part One"),
                },
            ]),
            anchor("g.html"),
            anchor("nobody links here"),
            Block::List {
                start: None,
                items: vec![
                    item(vec![para("one")]),
                    item(vec![anchor("f.html#Item 2"), para("two")]),
                ],
            },
            anchor("code"),
            Block::Code {
                lang: String::new(),
                text: "x".to_string(),
            },
        ]);

        assert_eq!(
            markdown,
            "[next](#part-one) [inside](#at-inside) [title](#part-one-2) [f.html#Item 2](#at-item-2) \
             [g.html#gone](#at-ghtml) [code](#at-code) gone\n\n\
             ## Part One\n\ntext\n\n## Part One\n\n\
             > <a id=\"at-inside\"></a>deep\n>\n> ### Part One\n\n\
             <a id=\"at-ghtml\"></a>\n\n\
             - one\n- <a id=\"at-item-2\"></a>two\n\n\
             <a id=\"at-code\"></a>\n\n```\nx\n```\n"
        );
    }

    #[test]
    fn footnotes_without_a_definition_disappear() {
        let mut inlines = Inlines::text("claim");
        inlines.push(Piece::Footnote("1".to_string()), PLAIN, None);
        inlines.push(Piece::Footnote("2".to_string()), PLAIN, None);
        let shape = outline(&to_markdown(&[
            Block::Paragraph(inlines),
            Block::Footnote {
                name: "1".to_string(),
                blocks: vec![para("source"), para("more")],
            },
        ]));

        assert_eq!(
            shape,
            "paragraph\n  \"claim\"\n  noteref 1\nnote 1\n  paragraph\n    \"source\"\n  paragraph\n    \"more\"\n"
        );
    }

    #[test]
    fn a_document_never_opens_with_front_matter() {
        let markdown = to_markdown(&[Block::Rule, para("--- x"), Block::Rule]);
        let (front_matter, _) =
            crate::render::frontmatter::extract(&markdown).expect("no front matter error");

        assert!(front_matter.is_none());
        assert_eq!(outline(&markdown).matches("thematicbreak").count(), 2);
    }

    #[test]
    fn link_destinations_cannot_break_out() {
        let link = |url: &str| {
            let mut inlines = Inlines::default();
            let link = Some(Link::Url(url.to_string()));
            inlines.push(Piece::Text("t".to_string()), PLAIN, link);
            paragraph(inlines)
        };

        assert_eq!(link("https://e.com/a_(b)"), "[t](<https://e.com/a_(b)>)\n");
        assert_eq!(link("a b>\n<c"), "[t](<a b%3E%3Cc>)\n");
        assert_eq!(link("?a=1&copy;=2"), "[t](?a=1&amp;copy;=2)\n");
    }

    #[test]
    fn runaway_nesting_is_flattened() {
        let mut block = para("deep");
        for _ in 0..200 {
            block = Block::Quote(vec![block]);
        }

        let markdown = to_markdown(&[block]);

        assert_eq!(markdown.matches('>').count(), MAX_NESTING);
    }
}
