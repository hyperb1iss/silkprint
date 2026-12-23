//! Rebuilds a document as Markdown from the text of its pages.
//!
//! Works from type sizes, spacing and indentation only. When a guess would be
//! shaky, as with tables, the text is kept in its printed arrangement instead.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use super::geometry::cast::{cell, count, index};
use super::prose::{self, Join};
use super::scan::Flow;
use super::structure::OutlineEntry;
use super::text::PageText;

/// Share of the page height, at either end, where running heads live.
const MARGIN_ZONE: f32 = 0.14;
/// Text this much larger than the body is a heading.
const HEADING_SCALE: f32 = 1.12;

/// What reflow needs to know about a page.
#[derive(Debug, Default)]
pub(super) struct Page {
    lines: Vec<Line>,
    /// Extent of the page across its lines.
    across: (f32, f32),
}

#[derive(Debug, Clone)]
struct Line {
    text: String,
    /// Byte range and horizontal extent of every word.
    words: Vec<(Range<usize>, f32, f32)>,
    start: f32,
    end: f32,
    base: f32,
    size: f32,
    bold: bool,
    mono: bool,
    tabular: bool,
    region: usize,
    join: Join,
}

impl Page {
    pub fn new(text: &PageText, (width, height): (f32, f32)) -> Self {
        // Lines come sorted by how common their direction is. Text running any
        // other way is a margin stamp or a rotated label.
        let Some(flow) = text.lines().next().map(|line| line.flow()) else {
            return Self::default();
        };
        let lines = text
            .lines()
            .take_while(|line| line.flow() == flow)
            .map(|line| {
                let mut at = 0;
                let words = line
                    .words()
                    .map(|word| {
                        let range = at..at + word.text().len();
                        at = range.end + 1;
                        let (start, end) = word.along();
                        (range, start, end)
                    })
                    .collect();
                Line {
                    text: line.text().to_owned(),
                    words,
                    start: line.along().0,
                    end: line.along().1,
                    base: line.base(),
                    size: line.font_size(),
                    bold: line.is_bold(),
                    mono: line.is_mono(),
                    tabular: line.is_tabular(),
                    region: line.region(),
                    join: line.join(),
                }
            })
            .collect();
        let across = match flow {
            Flow::Right => (0.0, height),
            Flow::Down => (-width, 0.0),
            Flow::Left => (-height, 0.0),
            Flow::Up => (0.0, width),
        };
        Self { lines, across }
    }
}

/// A document's text as Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reflowed {
    pub markdown: String,
    /// The line of `markdown`, counted from 1, where each page starts. A page
    /// that opens in the middle of a paragraph starts at the next one.
    pub page_lines: Vec<usize>,
}

/// Writes the pages out as one Markdown document.
pub(super) fn reflow(pages: &[Page], outline: &[OutlineEntry]) -> Reflowed {
    let skipped = running_heads(pages, outline);
    let style = Style::measure(pages, &skipped, outline);
    let mut draft = Draft::new(&style);
    let mut firsts = Vec::with_capacity(pages.len());
    for (number, page) in pages.iter().enumerate() {
        firsts.push(draft.blocks.len());
        let kept: Vec<&Line> = page
            .lines
            .iter()
            .enumerate()
            .filter(|(line, _)| !skipped.contains(&(number, *line)))
            .map(|(_, line)| line)
            .collect();
        let mut region = None;
        for lines in paragraphs(&kept) {
            let first = lines[0];
            if region != Some(first.region) {
                region = Some(first.region);
                let right = kept
                    .iter()
                    .filter(|line| line.region == first.region)
                    .map(|line| line.end)
                    .fold(f32::NEG_INFINITY, f32::max);
                draft.enter_column(right);
            }
            draft.add(number, lines);
        }
    }
    let (markdown, lines) = write(&draft.blocks);
    let last = lines.last().copied().unwrap_or(1);
    let page_lines = firsts
        .into_iter()
        .map(|block| lines.get(block).copied().unwrap_or(last))
        .collect();
    Reflowed {
        markdown,
        page_lines,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Block {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    Item {
        depth: usize,
        marker: String,
        text: String,
    },
    /// Text whose arrangement matters: code and tables.
    Verbatim(Vec<String>),
}

/// The document so far.
struct Draft<'a> {
    style: &'a Style,
    blocks: Vec<Block>,
    /// The last body paragraph, while it might go on in the next column.
    cut: Option<Cut>,
    /// Right edge of the current column.
    right: f32,
    /// Where the items of the current list start, one entry per level.
    indents: Vec<f32>,
}

struct Cut {
    block: usize,
    size: f32,
    /// The last line runs to the edge, so the next word did not fit.
    is_full: bool,
    /// The column has ended since.
    is_open: bool,
}

/// Groups lines that belong to the same paragraph.
fn paragraphs<'a>(lines: &'a [&'a Line]) -> impl Iterator<Item = &'a [&'a Line]> {
    lines.chunk_by(|a, b| {
        let is_verbatim = |line: &Line| line.mono || line.tabular;
        if a.join != Join::Break {
            true
        } else if is_verbatim(a) || is_verbatim(b) {
            a.mono == b.mono
                && a.tabular == b.tabular
                && a.region == b.region
                && b.base - a.base < a.size.max(b.size) * 3.5
        } else {
            false
        }
    })
}

/// Document-wide measurements that turn sizes into structure.
struct Style {
    body: f32,
    /// Heading level by size bucket, largest first.
    levels: Vec<(i32, u8)>,
    /// Outline titles by page, reduced to their letters and digits.
    titles: HashMap<usize, Vec<(String, u8)>>,
    vocabulary: HashSet<String>,
}

fn bucket(size: f32) -> i32 {
    cell(size * 2.0)
}

/// The size most of the text is set in.
fn body_size<'a>(lines: impl Iterator<Item = &'a Line>) -> f32 {
    let mut sizes: HashMap<i32, usize> = HashMap::new();
    for line in lines.filter(|line| !line.mono) {
        *sizes.entry(bucket(line.size)).or_default() += line.text.len();
    }
    sizes
        .into_iter()
        .max_by_key(|(size, chars)| (*chars, *size))
        .map_or(10.0, |(size, _)| {
            f32::from(i16::try_from(size).unwrap_or(20)) / 2.0
        })
}

impl Style {
    fn measure(
        pages: &[Page],
        skipped: &HashSet<(usize, usize)>,
        outline: &[OutlineEntry],
    ) -> Self {
        let lines = || {
            pages.iter().enumerate().flat_map(|(page, content)| {
                content
                    .lines
                    .iter()
                    .enumerate()
                    .filter(move |(line, _)| !skipped.contains(&(page, *line)))
                    .map(move |(_, line)| (page, line))
            })
        };

        let body = body_size(lines().map(|(_, line)| line));

        let mut titles: HashMap<usize, Vec<(String, u8)>> = HashMap::new();
        for entry in outline {
            titles
                .entry(entry.page)
                .or_default()
                .push((letters(&entry.title), entry.level.saturating_add(1).min(6)));
        }

        let mut style = Self {
            body,
            levels: Vec::new(),
            titles,
            vocabulary: vocabulary(lines().map(|(_, line)| line)),
        };
        style.levels = style.rank(lines());
        style
    }

    /// Assigns heading levels to type sizes. The outline settles it where a
    /// size shows up in both; the rest falls in line by size.
    fn rank<'a>(&self, lines: impl Iterator<Item = (usize, &'a Line)>) -> Vec<(i32, u8)> {
        let mut votes: HashMap<i32, Vec<u8>> = HashMap::new();
        for (page, line) in lines {
            if self.is_large(line.size) && !line.mono && line.text.chars().any(char::is_alphabetic)
            {
                let vote = votes.entry(bucket(line.size)).or_default();
                vote.extend(self.outline_level(page, &line.text));
            }
        }
        let mut ranked: Vec<(i32, Vec<u8>)> = votes.into_iter().collect();
        ranked.sort_by_key(|(size, _)| std::cmp::Reverse(*size));

        let mut levels: Vec<(i32, u8)> = Vec::new();
        let mut next = 1;
        for (size, mut votes) in ranked {
            votes.sort_unstable();
            let level = match votes.get(votes.len() / 2) {
                Some(winner) => *winner,
                // A hair smaller than the size above it is the same level.
                None => match levels.last() {
                    Some((above, level)) if above - size <= 1 => *level,
                    _ => next,
                },
            };
            levels.push((size, level.min(6)));
            next = level.saturating_add(1).min(6);
        }
        levels
    }

    fn is_large(&self, size: f32) -> bool {
        size > self.body * HEADING_SCALE
    }

    fn outline_level(&self, page: usize, text: &str) -> Option<u8> {
        let titles = self.titles.get(&page)?;
        let text = letters(text);
        if text.is_empty() {
            return None;
        }
        // The number in front may be missing from either of the two.
        let unnumbered = |title: &str| {
            title
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .to_owned()
        };
        titles
            .iter()
            .find(|(title, _)| {
                *title == text || {
                    let (a, b) = (unnumbered(title), unnumbered(&text));
                    a == b && a.len() >= 4
                }
            })
            .map(|(_, level)| *level)
    }

    fn heading_level(&self, page: usize, lines: &[&Line], text: &str) -> Option<u8> {
        let first = lines.first()?;
        let length = text.chars().count();
        if first.mono
            || lines.len() > 4
            || length > 220
            || text.contains('@')
            || !text.chars().any(char::is_alphabetic)
        {
            return None;
        }
        if let Some(level) = self.outline_level(page, text) {
            return Some(level);
        }
        if self.is_large(first.size) {
            return self
                .levels
                .iter()
                .find(|(size, _)| *size == bucket(first.size))
                .map(|(_, level)| *level);
        }
        // Bold text on a line of its own, at body size.
        let starts_like_title = text
            .chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit());
        let is_bold_title = first.size > self.body * 0.95
            && lines.iter().all(|line| line.bold)
            && lines.len() <= 2
            && length <= 90
            && starts_like_title
            && !text.ends_with(['.', ',', ';', ':']);
        is_bold_title.then(|| {
            let smallest = self.levels.last().map_or(1, |(_, level)| *level);
            smallest.saturating_add(1).min(6)
        })
    }

    /// Joins the lines of a paragraph.
    fn flow(&self, lines: &[&Line]) -> String {
        let mut out = String::new();
        let mut join = None;
        for line in lines {
            self.append(&mut out, &line.text, join);
            join = Some(line.join);
        }
        out
    }

    fn append(&self, out: &mut String, text: &str, join: Option<Join>) {
        if out.is_empty() {
            out.push_str(text);
            return;
        }
        let first = text.chars().next().unwrap_or(' ');
        let join = join.unwrap_or_else(|| {
            let mut tail = out.chars().rev();
            let last = tail.next().unwrap_or(' ');
            prose::glue(tail.next(), last, first)
        });
        match join {
            Join::Tight => {}
            Join::Space | Join::Break => out.push(' '),
            Join::Hyphen => {
                if !self.keeps_hyphen(out, text) {
                    out.pop();
                }
            }
        }
        out.push_str(text);
    }

    /// Whether the hyphen between two line ends is part of the word, going by
    /// how the rest of the document spells it.
    fn keeps_hyphen(&self, before: &str, after: &str) -> bool {
        let is_part = |c: char| c.is_alphabetic() || c == '-';
        let head = before.trim_end_matches(['-', '\u{2010}']);
        let head = head
            .rsplit(|c| !is_part(c))
            .next()
            .unwrap_or("")
            .to_lowercase();
        let tail = after
            .split(|c| !is_part(c))
            .next()
            .unwrap_or("")
            .to_lowercase();
        if self.vocabulary.contains(&format!("{head}{tail}")) {
            return false;
        }
        self.vocabulary.contains(&format!("{head}-{tail}"))
            || (head.len() >= 4
                && tail.len() >= 4
                && self.vocabulary.contains(&head)
                && self.vocabulary.contains(&tail))
    }
}

impl<'a> Draft<'a> {
    fn new(style: &'a Style) -> Self {
        Self {
            style,
            blocks: Vec::new(),
            cut: None,
            right: 0.0,
            indents: Vec::new(),
        }
    }

    fn enter_column(&mut self, right: f32) {
        self.right = right;
        self.indents.clear();
        if let Some(cut) = &mut self.cut {
            cut.is_open = true;
        }
    }

    fn add(&mut self, page: usize, lines: &[&Line]) {
        let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
            return;
        };
        // A lone word in a fixed-pitch font is more likely a name or address.
        let is_code = first.mono && (lines.len() > 1 || first.words.len() > 1);
        if is_code || first.tabular {
            self.indents.clear();
            self.blocks.push(Block::Verbatim(typeset(lines)));
            return;
        }

        let text = self.style.flow(lines);
        if let Some(level) = self.style.heading_level(page, lines, &text) {
            self.indents.clear();
            self.cut = None;
            self.blocks.push(Block::Heading { level, text });
            return;
        }
        if self.resume(first, &text) {
            return;
        }

        let block = if let Some((marker, text)) = item(first, &text) {
            Block::Item {
                depth: self.depth(first),
                marker,
                text,
            }
        } else {
            self.indents.clear();
            Block::Paragraph(text)
        };
        // Footnotes and captions do not interrupt the body.
        let is_body = match &block {
            Block::Paragraph(text) => !is_caption(text),
            _ => true,
        };
        if is_body && first.size > self.style.body * 0.95 {
            self.cut = match &block {
                Block::Paragraph(text) | Block::Item { text, .. } if !ends_sentence(text) => {
                    Some(Cut {
                        block: self.blocks.len(),
                        size: first.size,
                        is_full: last.end > self.right - last.size * 1.5,
                        is_open: false,
                    })
                }
                _ => None,
            };
        }
        self.blocks.push(block);
    }

    /// Adds `text` to a paragraph that the end of a column cut off, if that is
    /// what it belongs to.
    fn resume(&mut self, first: &Line, text: &str) -> bool {
        let Some(cut) = &self.cut else {
            return false;
        };
        let is_same_size = (cut.size - first.size).abs() < first.size * 0.05;
        let is_wanted = text.starts_with(char::is_lowercase)
            || (cut.is_full && !is_caption(text) && item(first, text).is_none());
        if !(cut.is_open && is_same_size && is_wanted) {
            return false;
        }
        let Some(Block::Paragraph(earlier) | Block::Item { text: earlier, .. }) =
            self.blocks.get_mut(cut.block)
        else {
            return false;
        };
        self.style.append(earlier, text, None);
        self.cut = None;
        true
    }

    /// Nesting depth of a list item, going by the items before it.
    fn depth(&mut self, first: &Line) -> usize {
        let slack = first.size * 0.6;
        while self
            .indents
            .last()
            .is_some_and(|indent| first.start < indent - slack)
        {
            self.indents.pop();
        }
        if self
            .indents
            .last()
            .is_none_or(|indent| first.start > indent + slack)
        {
            self.indents.push(first.start);
        }
        self.indents.len().saturating_sub(1).min(5)
    }
}

/// Every word that is certainly spelled out in full.
fn vocabulary<'a>(lines: impl Iterator<Item = &'a Line>) -> HashSet<String> {
    let mut words = HashSet::new();
    let mut is_continued = false;
    for line in lines {
        let last = line.words.len().saturating_sub(1);
        for (at, (range, ..)) in line.words.iter().enumerate() {
            let ends_line = at == last && line.join == Join::Hyphen;
            if ends_line || (at == 0 && is_continued) {
                continue;
            }
            let word = line.text[range.clone()].trim_matches(|c: char| !c.is_alphabetic());
            if word.len() > 2 && word.chars().all(|c| c.is_alphabetic() || c == '-') {
                words.insert(word.to_lowercase());
            }
        }
        is_continued = line.join == Join::Hyphen;
    }
    words
}

fn letters(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end_matches([')', ']', '"', '\'', '\u{201D}', '\u{2019}'])
        .ends_with(['.', '!', '?', ':', ';', '\u{3002}'])
}

/// `Figure 3: ...` and the like, which float between unrelated paragraphs.
fn is_caption(text: &str) -> bool {
    let mut words = text.split(' ');
    let label = words.next().unwrap_or_default().to_lowercase();
    let number = words.next().unwrap_or_default();
    matches!(
        label.as_str(),
        "figure" | "fig." | "table" | "listing" | "algorithm"
    ) && number.starts_with(|c: char| c.is_ascii_digit())
        && number.ends_with([':', '.'])
}

/// Splits a list item into its Markdown marker and text.
fn item(first: &Line, text: &str) -> Option<(String, String)> {
    let (mark, rest) = text.split_once(' ')?;
    if prose::has_leader(text.chars()) {
        return Some(("-".to_owned(), shorten_leader(text)));
    }
    let gap = match first.words.as_slice() {
        [(_, _, end), (_, start, _), ..] => (start - end) / first.size,
        _ => 0.0,
    };
    if prose::is_bullet_mark(mark, gap) {
        return Some(("-".to_owned(), rest.to_owned()));
    }
    let number = mark.strip_suffix(['.', ')'])?;
    let is_number = (1..=3).contains(&number.len()) && number.chars().all(|c| c.is_ascii_digit());
    is_number.then(|| (mark.to_owned(), rest.to_owned()))
}

/// `Title . . . . . . 12` becomes `Title ... 12`, with a real ellipsis.
fn shorten_leader(text: &str) -> String {
    let is_filler = |c: char| c == ' ' || prose::is_leader(c);
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(is_filler) {
        let (word, tail) = rest.split_at(at);
        let end = tail.find(|c| !is_filler(c)).unwrap_or(tail.len());
        let (filler, tail) = tail.split_at(end);
        out.push_str(word);
        if prose::has_leader(filler.chars()) {
            out.push_str(" \u{2026} ");
        } else {
            out.push_str(filler);
        }
        rest = tail;
    }
    out.push_str(rest);
    out.trim_end().to_owned()
}

/// Sets lines on a character grid that mirrors their printed positions.
fn typeset(lines: &[&Line]) -> Vec<String> {
    let left = lines.iter().map(|l| l.start).fold(f32::INFINITY, f32::min);
    let mut widths: Vec<f32> = lines
        .iter()
        .flat_map(|line| {
            line.words.iter().map(|(range, start, end)| {
                let chars = line.text[range.clone()].chars().count();
                (end - start) / count(chars.max(1))
            })
        })
        .collect();
    widths.sort_by(f32::total_cmp);
    let advance = widths
        .get(widths.len() / 2)
        .copied()
        .unwrap_or(5.0)
        .max(0.5);
    let is_mono = lines.iter().all(|line| line.mono);
    let leading = lines
        .windows(2)
        .map(|pair| pair[1].base - pair[0].base)
        .filter(|step| *step > 0.5)
        .fold(f32::INFINITY, f32::min);

    let mut out: Vec<String> = Vec::new();
    let mut previous: Option<&Line> = None;
    for line in lines {
        if let Some(previous) = previous
            && is_mono
            && line.base - previous.base > leading * 1.7
        {
            out.push(String::new());
        }
        let mut row = String::new();
        let mut columns = 0;
        let mut end_of_last = None;
        for (range, start, end) in &line.words {
            let mut column = index((start - left) / advance).min(400);
            if let Some(last) = end_of_last {
                // Cells stay apart even where the text is wider than the grid.
                let is_cell = !is_mono && (start - last) / line.size > 1.0;
                column = if is_mono || is_cell {
                    column.max(columns + if is_cell { 2 } else { 1 })
                } else {
                    columns + 1
                };
            }
            row.extend(std::iter::repeat_n(' ', column.saturating_sub(columns)));
            let word = &line.text[range.clone()];
            row.push_str(word);
            columns = column.max(columns) + word.chars().count();
            end_of_last = Some(*end);
        }
        out.push(row);
        previous = Some(line);
    }
    out
}

/// Finds running headers, footers and page numbers, as `(page, line)`.
///
/// Losing text is worse than keeping a stray header, so a line that could be
/// content is given the benefit of the doubt.
fn running_heads(pages: &[Page], outline: &[OutlineEntry]) -> HashSet<(usize, usize)> {
    let lines = || pages.iter().flat_map(|page| &page.lines);
    let body = body_size(lines());
    let is_large = |line: &Line| line.size > body * HEADING_SCALE;
    let titles: HashSet<String> = lines()
        .filter(|line| is_large(line))
        .map(|line| letters(&line.text))
        .collect();
    let listed: HashSet<(usize, String)> = outline
        .iter()
        .map(|entry| (entry.page, letters(&entry.title)))
        .collect();

    let mut candidates: Vec<Candidate> = pages
        .iter()
        .enumerate()
        .flat_map(|(number, page)| edge_lines(number, page))
        .collect();
    let content = |candidate: &Candidate| &pages[candidate.page].lines[candidate.line];
    let numbering = Numbering::find(&candidates, pages.len());
    numbering.apply(&mut candidates, |candidate| {
        is_large(&pages[candidate.page].lines[candidate.line])
    });

    let mut repeats: HashMap<(&str, i32), BTreeSet<usize>> = HashMap::new();
    for candidate in &candidates {
        repeats
            .entry((&candidate.key, candidate.band))
            .or_default()
            .insert(candidate.page);
    }
    let copies = |candidate: &Candidate| {
        (candidate.band - 1..=candidate.band + 1)
            .filter_map(|band| repeats.get(&(candidate.key.as_str(), band)))
            .max_by_key(|pages| pages.len())
            .map_or((0, None), |pages| (pages.len(), pages.first().copied()))
    };

    let mut skipped = HashSet::new();
    let mut rows: HashSet<(usize, i32)> = HashSet::new();
    let mut others: Vec<&Candidate> = Vec::new();
    for candidate in &candidates {
        let line = content(candidate);
        let (copies, first) = copies(candidate);
        let is_repeated = copies >= 3 || (copies == 2 && pages.len() <= 4);
        let is_head = if is_large(line) || line.tabular || line.mono {
            // Set like a heading, a table or code, so it stays where it comes
            // up first. The same large title on a few pages is just a title.
            is_repeated
                && (candidate.numbered > 0
                    || (first != Some(candidate.page) && copies * 2 > pages.len()))
        } else if listed.contains(&(candidate.page, letters(&line.text)))
            && !has_twin(&pages[candidate.page], candidate.line)
        {
            false
        } else {
            // A header set like the body text and standing apart from it is one
            // even if it changes with every section, as long as it echoes a
            // title or holds the page number.
            let is_echo = candidate.is_outermost
                && candidate.is_isolated
                && line.size < body * 1.05
                && (copies >= 2
                    || candidate.numbered >= 5
                    || titles.contains(&letters(&candidate.key)));
            is_repeated || is_echo
        };
        let is_page_number = candidate.is_outermost
            && !is_large(line)
            && is_page_number(&line.text)
            && (numbering.has_offset(candidate)
                || (candidate.is_isolated && candidate.may_be_page_number(&line.text)));
        if is_head || is_page_number {
            skipped.insert((candidate.page, candidate.line));
            rows.insert((candidate.page, candidate.base));
        } else if candidate.is_outermost && !is_large(line) {
            others.push(candidate);
        }
    }
    // The other half of a header, such as a chapter title that changes.
    skipped.extend(
        others
            .into_iter()
            .filter(|candidate| rows.contains(&(candidate.page, candidate.base)))
            .map(|candidate| (candidate.page, candidate.line)),
    );
    skipped
}

/// Whether another line of the page has the same words.
fn has_twin(page: &Page, line: usize) -> bool {
    let text = letters(&page.lines[line].text);
    let mut others = page.lines.iter().enumerate();
    others.any(|(other, content)| other != line && letters(&content.text) == text)
}

/// The first and last two printed rows of a page, as far as they are in its
/// margins.
fn edge_lines(number: usize, page: &Page) -> Vec<Candidate> {
    let (top, bottom) = page.across;
    let zone = (bottom - top) * MARGIN_ZONE;
    let mut order: Vec<usize> = (0..page.lines.len()).collect();
    order.sort_by(|a, b| page.lines[*a].base.total_cmp(&page.lines[*b].base));

    let mut out = Vec::new();
    let mut gather = |lines: &mut dyn Iterator<Item = usize>, edge: f32| {
        let mut rows = 0;
        let mut last = f32::NEG_INFINITY;
        for line in lines {
            let content = &page.lines[line];
            // A row can consist of several pieces.
            if (content.base - last).abs() > 2.0 {
                rows += 1;
                last = content.base;
            }
            if rows > 2 || (content.base - edge).abs() > zone {
                break;
            }
            // Dots lead from a title to its page in a table of contents.
            if content.text.contains("....") || content.text.contains(". . . .") {
                continue;
            }
            let clearance = page
                .lines
                .iter()
                .map(|other| (other.base - content.base).abs())
                .filter(|distance| *distance > 2.0)
                .fold(f32::INFINITY, f32::min);
            out.push(Candidate {
                page: number,
                line,
                is_outermost: rows == 1,
                is_isolated: clearance > content.size * 1.8,
                band: cell((content.base - edge) / 8.0),
                base: cell(content.base),
                key: content.text.to_lowercase(),
                numbers: numbers(&content.text),
                numbered: 0,
            });
        }
    };
    gather(&mut order.iter().copied(), top);
    gather(&mut order.iter().rev().copied(), bottom);
    out
}

/// Where a document prints its page numbers. They run at a fixed distance from
/// the page index, and sit in the same place on the page and in the line.
struct Numbering {
    /// How many pages in a row have a number with this offset, band and place.
    pages: HashMap<(i64, i32, i32), usize>,
}

impl Numbering {
    fn find(candidates: &[Candidate], page_count: usize) -> Self {
        let mut pages: HashMap<(i64, i32, i32), BTreeSet<usize>> = HashMap::new();
        for candidate in candidates {
            for spot in candidate.spots().flatten() {
                pages.entry(spot).or_default().insert(candidate.page);
            }
        }
        let is_enough = |count: usize| count >= 3 || (count == 2 && page_count <= 4);
        Self {
            pages: pages
                .into_iter()
                .map(|(spot, on)| (spot, longest_run(&on)))
                .filter(|(_, count)| is_enough(*count))
                .collect(),
        }
    }

    /// Whether a number of the line fits the page numbers found anywhere.
    fn has_offset(&self, candidate: &Candidate) -> bool {
        candidate.numbers.iter().any(|number| {
            let offset = offset(*number, candidate.page);
            self.pages.keys().any(|(known, ..)| *known == offset)
        })
    }

    /// Takes the page numbers out of what the lines say, so that pages compare
    /// equal. Any other number is a part of the text.
    fn apply(&self, candidates: &mut [Candidate], is_large: impl Fn(&Candidate) -> bool) {
        let readings: Vec<Vec<Reading>> = candidates
            .iter()
            .map(|candidate| self.readings(candidate, is_large(candidate)))
            .collect();
        let mut known: HashMap<&str, usize> = HashMap::new();
        for reading in readings.iter().flatten().filter(|it| it.support > 0) {
            *known.entry(&reading.key).or_default() += 1;
        }
        for (candidate, readings) in candidates.iter_mut().zip(&readings) {
            // Once a header is known its number no longer has to add up: slides
            // that build up over several pages share one.
            let copies = |reading: &Reading| match known.get(reading.key.as_str()) {
                Some(copies) if reading.support > 0 || !reading.key.is_empty() => *copies,
                _ => 0,
            };
            let best = readings.iter().max_by_key(|it| (copies(it), it.support));
            if let Some(reading) = best.filter(|reading| copies(reading) > 0) {
                candidate.key.clone_from(&reading.key);
                candidate.numbered = reading.support.max(copies(reading));
            }
        }
    }

    /// What the line would say without its page number, for every number that
    /// could be it. In a large line only one that it calls a page.
    fn readings(&self, candidate: &Candidate, is_large: bool) -> Vec<Reading> {
        let text = &candidate.key;
        let mut spots = candidate.spots();
        let mut at = 0;
        let mut out = Vec::new();
        for run in digit_runs(text) {
            let (before, after) = (&text[..at], &text[at + run.len()..]);
            at += run.len();
            if run.parse::<i64>().is_err() {
                continue;
            }
            let support = spots.next().and_then(|spots| {
                let counts = spots.iter().filter_map(|spot| self.pages.get(spot));
                counts.max().copied()
            });
            if !is_large || before.ends_with("page ") {
                out.push(Reading {
                    // Left and right pages have the number at opposite ends.
                    key: format!("{before}#{after}")
                        .trim_matches(['#', ' '])
                        .to_owned(),
                    support: support.unwrap_or(0),
                });
            }
        }
        out
    }
}

/// A line without one of its numbers.
struct Reading {
    key: String,
    /// The number of pages that have their page number where this one was.
    support: usize,
}

/// The most pages that follow each other closely. In a long document, numbers
/// that have nothing to do with each other line up here and there; page numbers
/// do so all along, except for the odd page that has none.
fn longest_run(pages: &BTreeSet<usize>) -> usize {
    let mut last = None;
    let (mut run, mut longest) = (0, 0);
    for page in pages {
        run = match last {
            Some(last) if page - last <= 4 => run + 1,
            _ => 1,
        };
        longest = longest.max(run);
        last = Some(page);
    }
    longest
}

fn offset(number: i64, page: usize) -> i64 {
    number.saturating_sub(i64::try_from(page).unwrap_or(i64::MAX))
}

/// A line near the edge of a page that may be a running head.
struct Candidate {
    page: usize,
    line: usize,
    is_outermost: bool,
    /// Set off from the text by more than ordinary line spacing.
    is_isolated: bool,
    /// Distance from the page edge in coarse steps, negative at the bottom.
    band: i32,
    base: i32,
    /// What it says, the same on every page it is repeated on.
    key: String,
    numbers: Vec<i64>,
    /// How many pages back up that the line holds a page number, zero if it
    /// has none.
    numbered: usize,
}

impl Candidate {
    /// Whether a line made up of a page number is one without others to go by.
    /// A lone number has to be that of the page.
    fn may_be_page_number(&self, text: &str) -> bool {
        text.parse::<usize>()
            .is_ok_and(|number| number == self.page + 1)
            || text.contains(|c: char| !c.is_ascii_digit())
    }

    /// For each number, the offsets, bands and places it could be found under.
    fn spots(&self) -> impl Iterator<Item = [(i64, i32, i32); 4]> {
        // Positions that differ by a hair can fall in neighboring bands.
        let (band, next) = (self.band, self.band + 1);
        self.numbers.iter().enumerate().map(move |(at, number)| {
            let offset = offset(*number, self.page);
            let place = |count: usize| i32::try_from(count).unwrap_or(i32::MAX - 1);
            let (left, right) = (place(at), -1 - place(self.numbers.len() - 1 - at));
            [
                (offset, band, left),
                (offset, band, right),
                (offset, next, left),
                (offset, next, right),
            ]
        })
    }
}

/// Every run of digits in a text, in order, between the pieces around them.
fn digit_runs(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let is_digit = rest.chars().next()?.is_ascii_digit();
        let end = rest
            .find(|c: char| c.is_ascii_digit() != is_digit)
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        rest = tail;
        Some(run)
    })
}

fn numbers(text: &str) -> Vec<i64> {
    digit_runs(text)
        .filter_map(|run| run.parse().ok())
        .collect()
}

/// Whether a line consists of a page number and nothing else.
fn is_page_number(text: &str) -> bool {
    let pattern: String = digit_runs(&text.to_lowercase())
        .map(|run| match run.as_bytes() {
            [b'0'..=b'9', ..] => "#",
            _ => run,
        })
        .collect();
    let is_ornament = |c: char| matches!(c, '-' | '\u{2013}' | '\u{2014}' | ' ' | '|');
    matches!(
        pattern.trim_matches(is_ornament),
        "#" | "#-#" | "page #" | "page # of #" | "# of #" | "# / #" | "#/#" | "p. #"
    ) || is_roman(text)
}

/// Front matter is numbered i, ii, iii.
fn is_roman(text: &str) -> bool {
    (1..=7).contains(&text.len()) && text.chars().all(|c| matches!(c, 'i' | 'v' | 'x' | 'l'))
}

/// The blocks as Markdown, and the line each one starts on.
fn write(blocks: &[Block]) -> (String, Vec<usize>) {
    let mut out = String::new();
    let mut starts = Vec::with_capacity(blocks.len());
    let mut line = 1;
    let mut counted = 0;
    let mut list = List::default();
    let mut previous: Option<&Block> = None;
    for block in blocks {
        let is_list = matches!(
            (previous, block),
            (Some(Block::Item { .. }), Block::Item { .. })
        );
        if !is_list {
            list = List::default();
            if previous.is_some() {
                out.push_str("\n\n");
            }
        }
        line += out[counted..].matches('\n').count();
        counted = out.len();
        // Items bring their own line break.
        starts.push(line + usize::from(is_list));
        match block {
            Block::Heading { level, text } => {
                out.extend(std::iter::repeat_n('#', usize::from(*level)));
                out.push(' ');
                let text = escape(text);
                // Number signs after a space would count as closing ones.
                let words = text.trim_end_matches('#');
                out.push_str(words);
                if words.len() < text.len() && words.ends_with(' ') {
                    out.push('\\');
                }
                out.push_str(&text[words.len()..]);
            }
            Block::Paragraph(text) => out.push_str(&escape(text)),
            Block::Item {
                depth,
                marker,
                text,
            } => list.write(&mut out, *depth, marker, text),
            Block::Verbatim(lines) => {
                let ticks = lines
                    .iter()
                    .flat_map(|line| line.split(|c| c != '`'))
                    .map(str::len)
                    .max()
                    .unwrap_or(0);
                let fence = "`".repeat(ticks.max(2) + 1);
                out.push_str(&fence);
                for line in lines {
                    out.push('\n');
                    out.push_str(line);
                }
                out.push('\n');
                out.push_str(&fence);
            }
        }
        previous = Some(block);
    }
    if !out.is_empty() {
        out.push('\n');
    }
    (out, starts)
}

/// The list being written.
#[derive(Default)]
struct List {
    /// The last item on every level that is still open.
    open: Vec<OpenItem>,
    is_started: bool,
    /// The last item had to be written as a paragraph.
    is_broken: bool,
}

struct OpenItem {
    /// Column its text starts in, where anything inside it has to start too.
    column: usize,
    number: Option<Number>,
}

/// What a numbered item is marked with, such as `7)`.
#[derive(Clone, Copy, PartialEq)]
struct Number {
    value: u32,
    delimiter: char,
}

impl List {
    fn write(&mut self, out: &mut String, depth: usize, marker: &str, text: &str) {
        let number = marker.chars().next_back().and_then(|delimiter| {
            let value = marker.strip_suffix(delimiter)?.parse().ok()?;
            Some(Number { value, delimiter })
        });
        let depth = depth.min(self.open.len());
        let column = match depth.checked_sub(1).and_then(|above| self.open.get(above)) {
            Some(parent) => parent.column,
            None => 0,
        };
        // Markdown numbers the items after the first by itself, so one that is
        // out of step would show up under another number.
        let expected = self.open.get(depth).and_then(|item| item.number);
        let is_in_step = match (expected, number) {
            (Some(last), Some(number)) => {
                let value = last.value.saturating_add(1);
                number == Number { value, ..last }
            }
            _ => true,
        };
        self.open.truncate(depth);

        if self.is_started {
            // Only a list that starts at one can follow a line of text.
            let opens_midway = expected.is_none() && number.is_some_and(|n| n.value != 1);
            let is_apart = self.is_broken || !is_in_step || opens_midway;
            out.push_str(if is_apart { "\n\n" } else { "\n" });
        }
        self.is_started = true;
        self.is_broken = !is_in_step;
        out.extend(std::iter::repeat_n(' ', column));
        if is_in_step {
            out.push_str(marker);
            out.push(' ');
            out.push_str(&escape(text));
            self.open.push(OpenItem {
                column: column + marker.len() + 1,
                number,
            });
        } else {
            out.push_str(&escape(&format!("{marker} {text}")));
        }
    }
}

/// Escapes one paragraph so that it reads back as the same plain text under
/// the Markdown extensions this crate enables.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for (at, mut word) in text.split(' ').enumerate() {
        if at > 0 {
            out.push(' ');
        } else {
            word = escape_start(&mut out, word);
        }
        // Escapes inside a bare address would end up in the link, or cut it.
        if is_url(word) || is_mail(word) {
            out.push_str(word);
            continue;
        }
        let mut before = '\0';
        for (index, c) in word.char_indices() {
            let rest = &word[index + c.len_utf8()..];
            let is_special = match c {
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~' | '^' | '$' | '|' => true,
                '=' => before == c || rest.starts_with(c),
                '&' => is_entity(rest),
                // Half an address.
                '.' => word[..index].ends_with("www"),
                ':' if rest.starts_with("//") => true,
                '@' => index > 0,
                ':' => is_shortcode(rest),
                _ => false,
            };
            if is_special {
                out.push('\\');
            }
            out.push(c);
            before = c;
        }
    }
    out
}

/// Whether a word is a web address that can stand as it is, possibly in
/// brackets or quotes. One with other marks in it could turn into something
/// else, such as a link that shows one address and leads to another.
fn is_url(word: &str) -> bool {
    let word = word.trim_start_matches(['(', '"', '\'', '\u{201C}', '\u{2018}']);
    let address = ["http://", "https://", "www."]
        .into_iter()
        .find_map(|scheme| word.strip_prefix(scheme));
    address.is_some_and(|address| {
        let is_part =
            |c: char| c.is_alphanumeric() || "-._~:/?#@!&'()+,;=%\"\u{201D}\u{2019}".contains(c);
        let mut colons = address.match_indices(':');
        let is_ambiguous = address.matches('~').count() > 1
            || (word.starts_with("www.") && address.contains("://"))
            || address.split('&').skip(1).any(is_entity)
            || colons.any(|(at, _)| is_shortcode(&address[at + 1..]));
        address.starts_with(char::is_alphanumeric) && address.chars().all(is_part) && !is_ambiguous
    })
}

/// Whether a word is a plain mail address, possibly in brackets.
fn is_mail(word: &str) -> bool {
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_');
    word.trim_start_matches('(')
        .trim_end_matches([')', '.', ',', ';'])
        .split_once('@')
        .is_some_and(|(name, host)| {
            let edges = [name.chars().next(), name.chars().next_back()];
            edges.iter().flatten().all(char::is_ascii_alphanumeric)
                && name.chars().all(is_part)
                && !name.contains("__")
                && host.starts_with(|c: char| c.is_ascii_alphanumeric())
                && host.chars().all(|c| c != '_' && is_part(c))
        })
}

/// Whether an ampersand followed by `rest` could be a character reference.
fn is_entity(rest: &str) -> bool {
    rest.contains(';')
}

/// Whether a colon followed by `rest` opens an emoji such as `:heart:`.
fn is_shortcode(rest: &str) -> bool {
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-');
    rest.split_once(':')
        .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(is_part))
}

/// Escapes a first word that would open a heading, list, rule or quote, and
/// returns what is left of it.
fn escape_start<'a>(out: &mut String, word: &'a str) -> &'a str {
    if word.is_empty() {
        return word;
    }
    let digits = word.trim_end_matches(['.', ')']);
    if digits.len() + 1 == word.len() && digits.chars().all(|c| c.is_ascii_digit()) {
        out.push_str(digits);
        out.push('\\');
        return &word[digits.len()..];
    }
    if word.chars().all(|c| c == '#') || word.chars().all(|c| c == '-') || matches!(word, "+" | ":")
    {
        out.push('\\');
    }
    word
}

#[cfg(test)]
mod tests {
    use comrak::nodes::{AstNode, ListDelimType, ListType, NodeValue};

    use super::*;

    /// What a reader of the Markdown sees: one entry per paragraph or heading,
    /// with the marks of list items in front.
    fn read_back(markdown: &str) -> Vec<String> {
        /// Links may only lead to an address that is written out in full.
        fn check_link(before: &str, shown: &str, url: &str) {
            assert!(url.ends_with(shown), "{shown:?} hides {url:?}");
            let is_cut =
                before.ends_with(|c: char| c.is_ascii_alphanumeric() || "._-+".contains(c));
            assert!(!is_cut, "{shown:?} is cut off from {before:?}");
        }

        fn visit<'a>(node: &'a AstNode<'a>, out: &mut Vec<String>) {
            for child in node.children() {
                match &child.data.borrow().value {
                    NodeValue::Paragraph | NodeValue::Heading(_) => out.push(mark(child)),
                    NodeValue::Text(text) => {
                        if let Some(last) = out.last_mut() {
                            last.push_str(text);
                        }
                    }
                    NodeValue::Link(link) => {
                        let mut shown = vec![String::new()];
                        visit(child, &mut shown);
                        let before = out.last().map_or("", String::as_str);
                        check_link(before, &shown[0], &link.url);
                    }
                    NodeValue::List(_) | NodeValue::Item(_) => {}
                    other => out.push(format!("{other:?}")),
                }
                visit(child, out);
            }
        }
        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, markdown);
        let mut out = Vec::new();
        visit(root, &mut out);
        out
    }

    /// The mark in front of a paragraph, if it is the first in a list item.
    fn mark<'a>(paragraph: &'a AstNode<'a>) -> String {
        let item = paragraph.parent().filter(|item| {
            matches!(item.data.borrow().value, NodeValue::Item(_))
                && paragraph.previous_sibling().is_none()
        });
        let Some(item) = item else {
            return String::new();
        };
        let list = item.parent().expect("items are in lists");
        let NodeValue::List(list) = &list.data.borrow().value else {
            return String::new();
        };
        match list.list_type {
            ListType::Bullet => "- ".to_owned(),
            ListType::Ordered => {
                let earlier =
                    std::iter::successors(item.previous_sibling(), |item| item.previous_sibling());
                let number = list.start + earlier.count();
                let delimiter = match list.delimiter {
                    ListDelimType::Period => '.',
                    ListDelimType::Paren => ')',
                };
                format!("{number}{delimiter} ")
            }
        }
    }

    /// Numbers below a limit, the same ones on every run.
    fn dice() -> impl FnMut(usize) -> usize {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        move |limit| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % 1_000_003).unwrap_or(0) % limit
        }
    }

    /// Text made to be mistaken for Markdown.
    fn hostile_texts() -> impl Iterator<Item = String> {
        const PARTS: [&str; 66] = [
            "me_too@x.example",
            "a.b",
            "@x.example",
            "_",
            "a",
            "b",
            "word",
            "1",
            "12",
            " ",
            " ",
            " ",
            " ",
            "*",
            "**",
            "_",
            "__",
            "`",
            "``",
            "~",
            "~~",
            "^",
            "$",
            "$$",
            "=",
            "==",
            "|",
            "||",
            "[",
            "]",
            "](",
            "[[",
            "]]",
            "[^",
            "(",
            ")",
            "<",
            ">",
            "<b>",
            "</b>",
            "!",
            "![",
            "#",
            "##",
            "-",
            "---",
            "+",
            ".",
            ")",
            ":",
            "::",
            ":heart:",
            "\\",
            "&",
            "&amp;",
            "&#42;",
            ";",
            "/",
            "http://",
            "https://",
            "www.",
            "example.com",
            "@",
            "\u{201C}",
            "\u{E9}",
            "[x]",
        ];
        let mut next = dice();
        (0..20_000).map(move |_| {
            let length = 1 + next(12);
            let text: String = (0..length).map(|_| PARTS[next(PARTS.len())]).collect();
            // Pages have no runs of spaces to begin with.
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        })
    }

    #[test]
    fn any_text_reads_back_unchanged() {
        for text in hostile_texts().filter(|text| !text.is_empty()) {
            let paragraph = write(&[Block::Paragraph(text.clone())]).0;
            assert_eq!(read_back(&paragraph), [text.as_str()], "{paragraph}");
            let heading = write(&[Block::Heading {
                level: 2,
                text: text.clone(),
            }])
            .0;
            assert_eq!(read_back(&heading), [text], "{heading}");
        }
    }

    #[test]
    fn list_items_show_the_marks_they_were_printed_with() {
        const MARKS: [&str; 9] = ["-", "-", "1.", "2.", "3.", "4.", "1)", "2)", "100."];
        let mut next = dice();
        for _ in 0..5_000 {
            let mut deepest = 0;
            let items: Vec<(usize, &str, String)> = (0..=next(7))
                .map(|index| {
                    let depth = next(deepest + 1);
                    deepest = depth + 1;
                    let mark = MARKS[next(MARKS.len())];
                    (depth, mark, format!("item {index}"))
                })
                .collect();
            let printed: Vec<String> = items
                .iter()
                .map(|(_, mark, text)| format!("{mark} {text}"))
                .collect();
            let mut blocks = vec![Block::Paragraph("Before.".to_owned())];
            blocks.extend(items.into_iter().map(|(depth, mark, text)| Block::Item {
                depth,
                marker: mark.to_owned(),
                text,
            }));
            blocks.push(Block::Paragraph("After.".to_owned()));
            let markdown = write(&blocks).0;
            let shown = read_back(&markdown);
            assert_eq!(shown[0], "Before.", "{markdown}");
            assert_eq!(shown[1..=printed.len()], printed, "{markdown}");
            assert_eq!(shown[printed.len() + 1..], ["After."], "{markdown}");
        }
    }
}
