//! Rebuilds a document as Markdown from the text of its pages.
//!
//! Works from type sizes, spacing and indentation only. When a guess would be
//! shaky, as with tables, the text is kept in its printed arrangement instead.

use std::collections::{HashMap, HashSet};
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

/// Writes the pages out as one Markdown document.
pub(super) fn markdown(pages: &[Page], outline: &[OutlineEntry]) -> String {
    let skipped = running_heads(pages);
    let style = Style::measure(pages, &skipped, outline);
    let mut draft = Draft::new(&style);
    for (number, page) in pages.iter().enumerate() {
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
    write(&draft.blocks)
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
        if is_verbatim(a) || is_verbatim(b) {
            a.mono == b.mono
                && a.tabular == b.tabular
                && a.region == b.region
                && b.base - a.base < a.size.max(b.size) * 3.5
        } else {
            a.join != Join::Break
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
fn running_heads(pages: &[Page]) -> HashSet<(usize, usize)> {
    let candidates: Vec<Candidate> = pages
        .iter()
        .enumerate()
        .flat_map(|(number, page)| edge_lines(number, page))
        .collect();
    let numbering = numbering(&candidates, pages.len());

    // A header set like the body text and standing apart from it is one even if
    // it changes with every section, as long as it echoes a title.
    let body = body_size(pages.iter().flat_map(|page| &page.lines));
    let titles: HashSet<String> = pages
        .iter()
        .flat_map(|page| &page.lines)
        .filter(|line| line.size > body * HEADING_SCALE)
        .map(|line| letters(&line.text))
        .collect();

    let mut repeats: HashMap<(&str, i32), HashSet<usize>> = HashMap::new();
    for candidate in &candidates {
        repeats
            .entry((&candidate.pattern, candidate.band))
            .or_default()
            .insert(candidate.page);
    }
    let copies = |candidate: &Candidate| {
        (candidate.band - 1..=candidate.band + 1)
            .filter_map(|band| repeats.get(&(candidate.pattern.as_str(), band)))
            .map(HashSet::len)
            .max()
            .unwrap_or(0)
    };

    let mut skipped = HashSet::new();
    let mut rows: HashSet<(usize, i32)> = HashSet::new();
    for candidate in &candidates {
        let copies = copies(candidate);
        let is_repeated = copies >= 3 || (copies == 2 && pages.len() <= 4);
        let is_page_number = candidate.is_outermost
            && (candidate.is_page_number
                || candidate
                    .offsets()
                    .any(|offset| numbering.contains(&offset)));
        let content = &pages[candidate.page].lines[candidate.line];
        let is_echo = candidate.is_outermost
            && candidate.is_isolated
            && content.size < body * 1.05
            && (copies >= 2 || titles.contains(&letters(&content.text)));
        if is_repeated || is_page_number || is_echo {
            skipped.insert((candidate.page, candidate.line));
            rows.insert((candidate.page, candidate.base));
        }
    }
    // The other half of a header, such as a chapter title that changes.
    for candidate in &candidates {
        if candidate.is_outermost && rows.contains(&(candidate.page, candidate.base)) {
            skipped.insert((candidate.page, candidate.line));
        }
    }
    skipped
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
            let clearance = page
                .lines
                .iter()
                .map(|other| (other.base - content.base).abs())
                .filter(|distance| *distance > 2.0)
                .fold(f32::INFINITY, f32::min);
            out.push(Candidate {
                is_outermost: rows == 1,
                is_isolated: clearance > content.size * 1.8,
                ..Candidate::new(number, line, (content.base - edge).abs(), content)
            });
        }
    };
    gather(&mut order.iter().copied(), top);
    gather(&mut order.iter().rev().copied(), bottom);
    out
}

/// Printed page numbers run at a fixed distance from the page index. Returns
/// the distances that show up often enough to be that.
fn numbering(candidates: &[Candidate], page_count: usize) -> HashSet<i64> {
    let mut pages: HashMap<i64, HashSet<usize>> = HashMap::new();
    for candidate in candidates {
        for offset in candidate.offsets() {
            pages.entry(offset).or_default().insert(candidate.page);
        }
    }
    pages
        .into_iter()
        .filter(|(_, on)| on.len() >= 3 || (on.len() == 2 && page_count <= 4))
        .map(|(offset, _)| offset)
        .collect()
}

/// A line near the edge of a page that may be a running head.
struct Candidate {
    page: usize,
    line: usize,
    is_outermost: bool,
    /// Distance from the page edge, in coarse steps.
    band: i32,
    base: i32,
    /// The text with every number replaced, so that pages compare equal.
    pattern: String,
    /// Numbers at either end that could be the page number.
    numbers: Vec<i64>,
    is_page_number: bool,
    /// Set off from the text by more than ordinary line spacing.
    is_isolated: bool,
}

impl Candidate {
    fn new(page: usize, line: usize, distance: f32, content: &Line) -> Self {
        let mut pattern = String::new();
        for c in content.text.chars() {
            if c.is_ascii_digit() {
                if !pattern.ends_with('#') {
                    pattern.push('#');
                }
            } else {
                pattern.extend(c.to_lowercase());
            }
        }
        let is_page_number = matches!(
            pattern.trim_matches(|c: char| matches!(c, '-' | '\u{2013}' | '\u{2014}' | ' ' | '|')),
            "#" | "page #" | "page # of #" | "# of #" | "# / #" | "#/#" | "p. #"
        ) || is_roman(&content.text);
        let words = [content.words.first(), content.words.last()];
        let numbers = words
            .into_iter()
            .flatten()
            .filter_map(|(range, ..)| content.text[range.clone()].parse().ok())
            .collect();
        Self {
            page,
            line,
            is_outermost: false,
            band: cell(distance / 8.0),
            base: cell(content.base),
            pattern,
            numbers,
            is_page_number,
            is_isolated: false,
        }
    }

    fn offsets(&self) -> impl Iterator<Item = i64> {
        let page = i64::try_from(self.page).unwrap_or(i64::MAX);
        self.numbers
            .iter()
            .map(move |number| number.saturating_sub(page))
    }
}

/// Front matter is numbered i, ii, iii.
fn is_roman(text: &str) -> bool {
    (1..=7).contains(&text.len()) && text.chars().all(|c| matches!(c, 'i' | 'v' | 'x' | 'l'))
}

fn write(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut previous: Option<&Block> = None;
    for block in blocks {
        let is_list = matches!(
            (previous, block),
            (Some(Block::Item { .. }), Block::Item { .. })
        );
        if previous.is_some() {
            out.push_str(if is_list { "\n" } else { "\n\n" });
        }
        match block {
            Block::Heading { level, text } => {
                out.extend(std::iter::repeat_n('#', usize::from(*level)));
                out.push(' ');
                out.push_str(&escape(text));
            }
            Block::Paragraph(text) => out.push_str(&escape(text)),
            Block::Item {
                depth,
                marker,
                text,
            } => {
                out.extend(std::iter::repeat_n(' ', depth * 4));
                out.push_str(marker);
                out.push(' ');
                out.push_str(&escape(text));
            }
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
    out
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
        // Escapes inside a bare URL would end up in the link.
        if word.contains("://") || word.starts_with("www.") {
            out.extend(word.chars().filter(|c| !matches!(c, '<' | '>')));
            continue;
        }
        let mut before = '\0';
        for (index, c) in word.char_indices() {
            let rest = &word[index + c.len_utf8()..];
            let is_special = match c {
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~' | '^' | '$' | '|' => true,
                '=' => before == c || rest.starts_with(c),
                '&' => rest.contains(';'),
                // An emoji shortcode such as `:heart:`.
                ':' => rest.split(':').next().is_some_and(|name| {
                    name.len() < rest.len()
                        && !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
                }),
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
