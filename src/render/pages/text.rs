//! The text of a page, with a position for every character.

use std::ops::Range;

use super::geometry::{Point, Rect};
use super::layout;
use super::prose::{self, Join};
use super::scan::Flow;

/// The words of a page, grouped into lines, in reading order.
#[derive(Debug, Default)]
pub struct PageText {
    text: String,
    chars: Vec<layout::PlacedChar>,
    words: Vec<WordSpan>,
    lines: Vec<LineSpan>,
}

#[derive(Debug, Clone)]
struct WordSpan {
    chars: Range<usize>,
    bytes: Range<usize>,
}

#[derive(Debug, Clone)]
struct LineSpan {
    words: Range<usize>,
    flow: Flow,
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

/// One occurrence of a search query on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    /// One box per line the match touches.
    pub rects: Vec<Rect>,
}

/// Text between two points on a page.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Selection {
    pub text: String,
    /// One box per selected line.
    pub rects: Vec<Rect>,
}

impl PageText {
    pub(super) fn new(lines: &[layout::Line]) -> Self {
        let joins = prose::joins(lines);
        let tabular = prose::tabular_rows(lines);
        let mut page = Self::default();
        for ((line, join), tabular) in lines.iter().zip(joins).zip(tabular) {
            let first = page.words.len();
            for word in &line.words {
                let (from_char, from_byte) = (page.chars.len(), page.text.len());
                page.text.extend(word.chars.iter().map(|c| c.ch));
                page.chars.extend_from_slice(&word.chars);
                page.words.push(WordSpan {
                    chars: from_char..page.chars.len(),
                    bytes: from_byte..page.text.len(),
                });
                page.text.push(' ');
            }
            page.text.pop();
            page.text.push('\n');
            page.lines.push(LineSpan {
                words: first..page.words.len(),
                flow: line.flow,
                start: line.start,
                end: line.end,
                base: line.base,
                size: line.size,
                bold: line.bold,
                mono: line.mono,
                tabular,
                region: line.region,
                join,
            });
        }
        page.text.pop();
        page.chars.shrink_to_fit();
        page.words.shrink_to_fit();
        page.lines.shrink_to_fit();
        page.text.shrink_to_fit();
        page
    }

    /// The page as plain text: one output line per printed line.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// True for pages without extractable text, such as unprocessed scans.
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn lines(&self) -> impl ExactSizeIterator<Item = Line<'_>> + DoubleEndedIterator {
        (0..self.lines.len()).map(|index| Line { page: self, index })
    }

    /// Finds `query`, ignoring case unless it contains an uppercase letter.
    /// Line breaks count as spaces, and hyphenated words are found whole.
    pub fn search(&self, query: &str) -> Vec<Match> {
        let has_upper = query.chars().any(char::is_uppercase);
        let needle = fold_query(query, has_upper);
        if needle.is_empty() {
            return Vec::new();
        }
        let hay = self.haystack(has_upper);
        let mut found = Vec::new();
        let mut at = 0;
        while at < hay.len() {
            match find_at(&hay, at, &needle) {
                Some(end) => {
                    let mut hits = hay[at..end].iter().filter_map(|cell| match cell {
                        Cell::Char { index, .. } => Some(*index),
                        _ => None,
                    });
                    if let Some(first) = hits.next() {
                        let last = hits.next_back().unwrap_or(first);
                        found.push(Match {
                            rects: self.rects(first..last + 1),
                        });
                    }
                    at = end;
                }
                None => at += 1,
            }
        }
        found
    }

    fn haystack(&self, keep_case: bool) -> Vec<Cell> {
        let mut hay = Vec::with_capacity(self.text.len());
        for line in &self.lines {
            for word in &self.words[line.words.clone()] {
                for index in word.chars.clone() {
                    fold(self.chars[index].ch, keep_case, |ch| {
                        hay.push(Cell::Char { ch, index });
                    });
                }
                hay.push(Cell::Space);
            }
            if let Some(last) = hay.last_mut() {
                *last = Cell::LineEnd;
            }
        }
        hay
    }

    /// How many characters there are, spaces and line breaks left out.
    /// Selections are ranges of them, in reading order.
    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// The text of a range of characters, and the boxes to highlight for it.
    pub fn select(&self, range: Range<usize>) -> Selection {
        let range = overlap(&range, &(0..self.len()));
        if range.is_empty() {
            return Selection::default();
        }
        Selection {
            text: self.slice(range.clone()),
            rects: self.rects(range),
        }
    }

    /// The word printed at `point`.
    pub fn word_at(&self, point: Point) -> Option<Range<usize>> {
        self.lines()
            .flat_map(|line| line.words())
            .find_map(|word| word.rect().contains(point).then(|| word.span.chars.clone()))
    }

    /// The paragraph printed around `point`.
    pub fn paragraph_at(&self, point: Point) -> Option<Range<usize>> {
        let at = self.lines().position(|line| line.rect().contains(point))?;
        let ends = |line: &LineSpan| line.join == Join::Break;
        let first = self.lines[..at]
            .iter()
            .rposition(ends)
            .map_or(0, |end| end + 1);
        let last = self.lines[at..]
            .iter()
            .position(ends)
            .map_or(self.lines.len() - 1, |end| at + end);
        let (first, last) = (
            self.line_chars(&self.lines[first]),
            self.line_chars(&self.lines[last]),
        );
        Some(first.start..last.end)
    }

    /// The gap between characters nearest to `point`: where a selection
    /// started or ended there would. A drag down one column leaves the other
    /// alone, since columns are read one after the other. `None` without text.
    pub fn caret(&self, point: Point) -> Option<usize> {
        // Text beside the pointer matters more than text above or below it.
        const ACROSS_WEIGHT: f32 = 3.0;
        let distance = |span: f32, low: f32, high: f32| (low - span).max(span - high).max(0.0);
        let line = self.lines.iter().min_by(|a, b| {
            let score = |line: &LineSpan| {
                let (along, across) = line.flow.local(point);
                let (top, bottom) = line.across();
                distance(along, line.start, line.end)
                    + distance(across, top, bottom) * ACROSS_WEIGHT
            };
            score(a).total_cmp(&score(b))
        })?;
        let (along, _) = line.flow.local(point);
        let middle = |index: usize| {
            let c = &self.chars[index];
            f32::midpoint(c.start, c.end)
        };
        // Beyond either end of the line, that is where the caret goes. A line
        // runs leftwards if its first word is the one farther right.
        let all = self.line_chars(line);
        if !(line.start..=line.end).contains(&along) {
            let is_leftward = match self.words[line.words.clone()] {
                [ref only] => prose::is_rtl(self.chars[only.chars.start].ch),
                [ref first, .., ref last] => middle(first.chars.start) > middle(last.chars.start),
                [] => false,
            };
            let is_start = (along < line.start) != is_leftward;
            return Some(if is_start { all.start } else { all.end });
        }
        let words = &self.words[line.words.clone()];
        let (word, nearest) = words
            .iter()
            .flat_map(|word| word.chars.clone().map(move |index| (word, index)))
            .min_by(|(_, a), (_, b)| {
                let distance = |index: usize| (along - middle(index)).abs();
                distance(*a).total_cmp(&distance(*b))
            })?;
        // Right-to-left text stores its characters with falling positions, and
        // a line can hold words of both kinds.
        let after = if nearest + 1 < word.chars.end {
            nearest + 1
        } else {
            nearest
        };
        let falls = if after > word.chars.start {
            middle(after - 1) > middle(after)
        } else {
            prose::is_rtl(self.chars[nearest].ch)
        };
        let is_before = (along < middle(nearest)) != falls;
        Some(if is_before { nearest } else { nearest + 1 })
    }

    fn line_chars(&self, line: &LineSpan) -> Range<usize> {
        let words = &self.words[line.words.clone()];
        match (words.first(), words.last()) {
            (Some(first), Some(last)) => first.chars.start..last.chars.end,
            _ => 0..0,
        }
    }

    /// Reading text for a character range, with wrapped lines joined back up.
    fn slice(&self, range: Range<usize>) -> String {
        let mut out = String::new();
        let mut join = None;
        for line in &self.lines {
            let covered = overlap(&self.line_chars(line), &range);
            if covered.is_empty() {
                continue;
            }
            match join {
                None | Some(Join::Tight) => {}
                Some(Join::Space) => out.push(' '),
                Some(Join::Break) => out.push('\n'),
                Some(Join::Hyphen) => {
                    out.pop();
                }
            }
            let mut spaced = false;
            for word in &self.words[line.words.clone()] {
                let part = overlap(&word.chars, &covered);
                if part.is_empty() {
                    continue;
                }
                if spaced {
                    out.push(' ');
                }
                out.extend(self.chars[part].iter().map(|c| c.ch));
                spaced = true;
            }
            join = Some(line.join);
        }
        out
    }

    /// One box per line touched by a character range.
    fn rects(&self, range: Range<usize>) -> Vec<Rect> {
        self.lines
            .iter()
            .filter_map(|line| {
                let part = overlap(&self.line_chars(line), &range);
                let chars = self.chars.get(part).filter(|chars| !chars.is_empty())?;
                let start = chars.iter().map(|c| c.start).fold(f32::INFINITY, f32::min);
                let end = chars
                    .iter()
                    .map(|c| c.end)
                    .fold(f32::NEG_INFINITY, f32::max);
                Some(line.flow.page_rect((start, end), line.across()))
            })
            .collect()
    }
}

impl LineSpan {
    fn across(&self) -> (f32, f32) {
        (self.base - self.size * 0.8, self.base + self.size * 0.25)
    }
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> Range<usize> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

/// A printed line of text.
#[derive(Debug, Clone, Copy)]
pub struct Line<'a> {
    page: &'a PageText,
    index: usize,
}

impl<'a> Line<'a> {
    fn span(&self) -> &'a LineSpan {
        &self.page.lines[self.index]
    }

    pub fn rect(&self) -> Rect {
        let span = self.span();
        span.flow.page_rect((span.start, span.end), span.across())
    }

    pub fn text(&self) -> &'a str {
        let words = &self.page.words[self.span().words.clone()];
        match (words.first(), words.last()) {
            (Some(first), Some(last)) => &self.page.text[first.bytes.start..last.bytes.end],
            _ => "",
        }
    }

    pub fn words(&self) -> impl ExactSizeIterator<Item = Word<'a>> + DoubleEndedIterator + use<'a> {
        let page = self.page;
        let line = self.span();
        line.words.clone().map(move |index| Word {
            page,
            line,
            span: &page.words[index],
        })
    }

    /// Font size in points.
    pub fn font_size(&self) -> f32 {
        self.span().size
    }

    pub(super) fn is_bold(&self) -> bool {
        self.span().bold
    }

    pub(super) fn is_mono(&self) -> bool {
        self.span().mono
    }

    pub(super) fn is_tabular(&self) -> bool {
        self.span().tabular
    }

    pub(super) fn join(&self) -> Join {
        self.span().join
    }

    pub(super) fn region(&self) -> usize {
        self.span().region
    }

    pub(super) fn flow(&self) -> Flow {
        self.span().flow
    }

    /// Extent along the reading direction.
    pub(super) fn along(&self) -> (f32, f32) {
        (self.span().start, self.span().end)
    }

    pub(super) fn base(&self) -> f32 {
        self.span().base
    }
}

/// A word and where it is printed.
#[derive(Debug, Clone, Copy)]
pub struct Word<'a> {
    page: &'a PageText,
    line: &'a LineSpan,
    span: &'a WordSpan,
}

impl<'a> Word<'a> {
    pub fn text(&self) -> &'a str {
        &self.page.text[self.span.bytes.clone()]
    }

    pub fn rect(&self) -> Rect {
        self.line.flow.page_rect(self.along(), self.line.across())
    }

    pub(super) fn along(&self) -> (f32, f32) {
        let chars = &self.page.chars[self.span.chars.clone()];
        (
            chars.iter().map(|c| c.start).fold(f32::INFINITY, f32::min),
            chars
                .iter()
                .map(|c| c.end)
                .fold(f32::NEG_INFINITY, f32::max),
        )
    }
}

/// A searchable page element.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cell {
    Char { ch: char, index: usize },
    Space,
    LineEnd,
}

/// Matches `needle` at `at` and returns where the match ends.
fn find_at(hay: &[Cell], at: usize, needle: &[char]) -> Option<usize> {
    let char_at = |index: usize| match hay.get(index) {
        Some(Cell::Char { ch, .. }) => Some(*ch),
        _ => None,
    };
    let mut cursor = at;
    for (typed, wanted) in needle.iter().enumerate() {
        // A line break can split a word: after a hyphen, or between any two
        // characters in scripts that do not use spaces.
        if typed > 0 && *wanted != ' ' {
            if char_at(cursor) == Some('-')
                && hay.get(cursor + 1) == Some(&Cell::LineEnd)
                && *wanted != '-'
            {
                cursor += 2;
            } else if hay.get(cursor) == Some(&Cell::LineEnd)
                && (needle[typed - 1] == '-'
                    || (prose::is_cjk(needle[typed - 1]) && prose::is_cjk(*wanted)))
            {
                cursor += 1;
            }
        }
        let is_match = match hay.get(cursor)? {
            Cell::Char { ch, .. } => ch == wanted,
            Cell::Space | Cell::LineEnd => *wanted == ' ',
        };
        if !is_match {
            return None;
        }
        cursor += 1;
    }
    Some(cursor)
}

fn fold_query(query: &str, keep_case: bool) -> Vec<char> {
    let mut out = Vec::new();
    for word in query.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in word.chars() {
            fold(ch, keep_case, |ch| out.push(ch));
        }
    }
    out
}

/// Evens out case and the typographic variants nobody types into a search box.
fn fold(ch: char, keep_case: bool, mut push: impl FnMut(char)) {
    match ch {
        '\u{2018}' | '\u{2019}' | '\u{201B}' | '\u{2032}' => push('\''),
        '\u{201C}' | '\u{201D}' | '\u{201F}' | '\u{2033}' => push('"'),
        '\u{2010}'..='\u{2015}' | '\u{2212}' => push('-'),
        _ if keep_case => push(ch),
        // Lowercase alone would leave a dot behind, or tell the two sigmas apart.
        '\u{130}' => push('i'),
        '\u{3C2}' => push('\u{3C3}'),
        _ => ch.to_lowercase().for_each(push),
    }
}
