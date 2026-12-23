//! Turns positioned characters into words, lines and columns.
//!
//! PDFs store glyphs, not text: spaces are often missing, two columns can be
//! interleaved line by line, and the drawing order means nothing. Reading order
//! is rebuilt from geometry alone.

use std::ops::Range;

use unicode_normalization::char::compose;

use super::geometry::cast::{cell, count, index};
use super::prose;
use super::scan::{Face, Flow, RawChar};

/// Ascent and descent assumed for every font, in ems.
const ASCENT: f32 = 0.75;
const DESCENT: f32 = 0.25;
/// A gap wider than this many ems separates two words. Kerning stays well
/// below it, and the tightest justified lines just above.
const WORD_GAP: f32 = 0.11;
/// The narrowest column gutter, in ems. Justified text rarely spaces words
/// this far apart, and never at the same spot over several lines.
const GUTTER: f32 = 0.85;
/// Fewest lines on each side of a column gutter.
const MIN_COLUMN_LINES: usize = 4;
/// Pages with more rows than this are not searched for columns.
const MAX_ROWS: usize = 1_500;
const MAX_COLUMN_DEPTH: u8 = 8;

#[derive(Debug, Clone, Copy)]
pub(super) struct PlacedChar {
    pub ch: char,
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone)]
pub(super) struct Word {
    pub chars: Vec<PlacedChar>,
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone)]
pub(super) struct Line {
    pub words: Vec<Word>,
    pub flow: Flow,
    pub start: f32,
    pub end: f32,
    pub base: f32,
    pub size: f32,
    pub bold: bool,
    pub mono: bool,
    /// Lines of the same column share a region.
    pub region: usize,
}

/// Arranges a page's characters into lines, in reading order.
pub(super) fn arrange(chars: &[RawChar], faces: &[Face]) -> Vec<Line> {
    let mut flows = Flow::ALL.map(|flow| {
        let total = chars.iter().filter(|c| c.flow == flow).count();
        (flow, total)
    });
    // The page reads in its dominant direction; the rest follows.
    flows.sort_by_key(|(_, total)| std::cmp::Reverse(*total));

    let mut lines = Vec::new();
    let mut region = 0;
    for (flow, _) in flows {
        let atoms = atoms(chars, flow);
        for column in columns(atoms, faces, 0) {
            for row in rows(column) {
                for layer in layers(row, chars) {
                    lines.extend(assemble(&layer, chars, faces, flow, region));
                }
            }
            region += 1;
        }
    }
    lines
}

/// A run of touching characters, drawn one after another on one baseline.
#[derive(Debug, Clone)]
struct Atom {
    chars: Range<usize>,
    start: f32,
    end: f32,
    base: f32,
    size: f32,
    face: u16,
    spaced: bool,
}

impl Atom {
    fn len(&self) -> usize {
        self.chars.len()
    }
}

fn atoms(chars: &[RawChar], flow: Flow) -> Vec<Atom> {
    let mut atoms: Vec<Atom> = Vec::new();
    for (at, c) in chars.iter().enumerate().filter(|(_, c)| c.flow == flow) {
        if let Some(atom) = atoms.last_mut()
            && atom.chars.end == at
            && !c.spaced
            && atom.face == c.face
            && (atom.base - c.base).abs() < c.size * 0.05
            && (atom.size - c.size).abs() < c.size * 0.02
            && (-0.3..WORD_GAP).contains(&((c.start - atom.end) / c.size))
            && c.start >= atom.start
        {
            atom.chars.end = at + 1;
            atom.end = atom.end.max(c.end);
            continue;
        }
        atoms.push(Atom {
            chars: at..at + 1,
            start: c.start,
            end: c.end,
            base: c.base,
            size: c.size,
            face: c.face,
            spaced: c.spaced,
        });
    }
    atoms
}

/// Groups atoms into rows by baseline, each sorted along the line.
fn rows(mut atoms: Vec<Atom>) -> Vec<Vec<Atom>> {
    atoms.sort_by(|a, b| a.base.total_cmp(&b.base).then(a.start.total_cmp(&b.start)));
    let mut rows: Vec<Row> = Vec::new();
    for atom in atoms {
        match rows.last_mut() {
            Some(row) if atom.base - row.base < row.size.min(atom.size) * 0.35 => row.push(atom),
            _ => rows.push(Row::new(atom)),
        }
    }
    let mut rows = attach_scripts(rows);
    for row in &mut rows {
        row.atoms.sort_by(|a, b| a.start.total_cmp(&b.start));
    }
    rows.into_iter().map(|row| row.atoms).collect()
}

struct Row {
    atoms: Vec<Atom>,
    /// Baseline and size of the row's largest text.
    base: f32,
    size: f32,
}

impl Row {
    fn new(atom: Atom) -> Self {
        Self {
            base: atom.base,
            size: atom.size,
            atoms: vec![atom],
        }
    }

    fn push(&mut self, atom: Atom) {
        if atom.size > self.size * 1.05 {
            self.base = atom.base;
            self.size = atom.size;
        }
        self.atoms.push(atom);
    }

    /// How much of `other`'s height lies within this row, from 0 to 1.
    fn covers(&self, other: &Self) -> f32 {
        let top = (self.base - self.size * ASCENT).max(other.base - other.size * ASCENT);
        let bottom = (self.base + self.size * DESCENT).min(other.base + other.size * DESCENT);
        (bottom - top) / other.size
    }

    fn is_clear_of(&self, other: &Self) -> bool {
        other.atoms.iter().all(|theirs| {
            self.atoms.iter().all(|ours| {
                let slack = theirs.size * 0.1;
                theirs.end <= ours.start + slack || theirs.start >= ours.end - slack
            })
        })
    }
}

/// Folds superscript and subscript rows into the line they belong to.
fn attach_scripts(rows: Vec<Row>) -> Vec<Row> {
    let mut kept: Vec<Row> = Vec::with_capacity(rows.len());
    let mut raised: Option<Row> = None;
    for mut row in rows {
        if let Some(script) = raised.take() {
            if script.size < row.size * 0.86
                && row.covers(&script) > 0.45
                && row.is_clear_of(&script)
            {
                row.atoms.extend(script.atoms);
            } else {
                kept.push(script);
            }
        }
        match kept.last_mut() {
            Some(line)
                if row.size < line.size * 0.86
                    && line.covers(&row) > 0.45
                    && line.is_clear_of(&row) =>
            {
                line.atoms.extend(row.atoms);
            }
            // Held back until the next row shows whether it sits on top of it.
            _ => raised = Some(row),
        }
    }
    kept.extend(raised);
    kept
}

/// Separates strings that were printed over one another, usually text hidden
/// under a box. Sorted by position alone, their words would interleave.
fn layers(row: Vec<Atom>, chars: &[RawChar]) -> Vec<Vec<Atom>> {
    let collides = |a: &Atom, b: &Atom| {
        let shared = a.end.min(b.end) - a.start.max(b.start);
        a.len() > 1 && b.len() > 1 && shared > a.size.max(b.size) * 0.6
    };
    // Sorted by start, a collision is always with something recent.
    let has_collision = row
        .iter()
        .enumerate()
        .any(|(at, a)| row[at + 1..].iter().take(4).any(|b| collides(a, b)));
    if !has_collision {
        return vec![row];
    }

    let mut atoms = row;
    atoms.sort_by_key(|atom| atom.chars.start);
    let mut layers: Vec<Vec<Atom>> = Vec::new();
    for string in atoms.chunk_by(|a, b| {
        a.chars.end == b.chars.start && b.start >= a.end - a.size * 0.3 && b.start < a.end + a.size
    }) {
        let is_free =
            |layer: &&mut Vec<Atom>| layer.iter().all(|a| string.iter().all(|b| !collides(a, b)));
        match layers.iter_mut().find(is_free) {
            Some(layer) => layer.extend_from_slice(string),
            None => layers.push(string.to_vec()),
        }
    }
    let mut seen: Vec<String> = Vec::new();
    layers.retain_mut(|layer| {
        layer.sort_by(|a, b| a.start.total_cmp(&b.start));
        let text: String = layer
            .iter()
            .flat_map(|atom| chars[atom.chars.clone()].iter().map(|c| c.ch))
            .collect();
        let is_copy = seen.iter().any(|other| other.contains(&text));
        seen.push(text);
        !is_copy
    });
    layers
}

/// Splits a region into columns, recursively, and returns them in the order
/// they are read: what is above a gutter, its left side, its right side, and
/// what is below.
fn columns(atoms: Vec<Atom>, faces: &[Face], depth: u8) -> Vec<Vec<Atom>> {
    if atoms.is_empty() {
        return Vec::new();
    }
    if depth >= MAX_COLUMN_DEPTH || atoms.len() < 2 * MIN_COLUMN_LINES {
        return vec![atoms];
    }
    let Some(gutter) = find_gutter(&atoms, faces) else {
        return vec![atoms];
    };
    let middle = f32::midpoint(gutter.x0, gutter.x1);
    let mut parts: [Vec<Atom>; 4] = Default::default();
    for atom in atoms {
        let part = if atom.base < gutter.top {
            0
        } else if atom.base > gutter.bottom {
            3
        } else if f32::midpoint(atom.start, atom.end) < middle {
            1
        } else {
            2
        };
        parts[part].push(atom);
    }
    parts
        .into_iter()
        .flat_map(|part| columns(part, faces, depth + 1))
        .collect()
}

/// A blank vertical strip with a column of text on either side.
#[derive(Debug, Clone, Copy)]
struct Gutter {
    x0: f32,
    x1: f32,
    /// First and last baseline beside the strip.
    top: f32,
    bottom: f32,
}

/// Text on one row between two gaps wide enough to be a gutter.
#[derive(Debug, Clone, Copy)]
struct Fragment {
    start: f32,
    end: f32,
    base: f32,
    chars: usize,
    mono: bool,
}

fn fragments(row: &[Atom], faces: &[Face], gap: f32) -> Vec<Fragment> {
    let mut out: Vec<Fragment> = Vec::new();
    for atom in row {
        let mono = faces.get(usize::from(atom.face)).is_some_and(|f| f.mono);
        match out.last_mut() {
            Some(last) if atom.start - last.end < gap => {
                last.end = last.end.max(atom.end);
                last.chars += atom.len();
                last.mono &= mono;
            }
            _ => out.push(Fragment {
                start: atom.start,
                end: atom.end,
                base: atom.base,
                chars: atom.len(),
                mono,
            }),
        }
    }
    out
}

fn find_gutter(atoms: &[Atom], faces: &[Face]) -> Option<Gutter> {
    let em = median(atoms.iter().map(|atom| atom.size).collect())?;
    let gap = em * GUTTER;
    let rows: Vec<Vec<Fragment>> = rows(atoms.to_vec())
        .iter()
        .map(|row| fragments(row, faces, gap))
        .collect();
    if rows.len() > MAX_ROWS {
        return None;
    }
    strips(&rows, gap)
        .into_iter()
        .filter_map(|strip| judge(&strip, &rows, em))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, gutter)| gutter)
}

/// A blank strip spanning consecutive rows.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Strip {
    x0: f32,
    x1: f32,
    first: usize,
    last: usize,
}

/// Lists the maximal blank strips at least `gap` wide by sweeping down the page.
fn strips(rows: &[Vec<Fragment>], gap: f32) -> Vec<Strip> {
    const MAX_ACTIVE: usize = 256;
    let mut done = Vec::new();
    let mut active: Vec<Strip> = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        let edges = row.iter().map(|f| f.end);
        let starts = row.iter().map(|f| f.start);
        let blanks: Vec<(f32, f32)> = std::iter::once(f32::NEG_INFINITY)
            .chain(edges)
            .zip(starts.chain(std::iter::once(f32::INFINITY)))
            .filter(|(x0, x1)| x1 - x0 >= gap)
            .collect();

        let mut next: Vec<Strip> = Vec::new();
        let mut add = |strip: Strip| match next.iter_mut().find(|other| {
            other.x0.total_cmp(&strip.x0).is_eq() && other.x1.total_cmp(&strip.x1).is_eq()
        }) {
            Some(other) => other.first = other.first.min(strip.first),
            None => next.push(strip),
        };
        for strip in &active {
            let mut intact = false;
            for (x0, x1) in &blanks {
                let shared = (strip.x0.max(*x0), strip.x1.min(*x1));
                if shared.1 - shared.0 >= gap {
                    intact |= shared == (strip.x0, strip.x1);
                    add(Strip {
                        x0: shared.0,
                        x1: shared.1,
                        first: strip.first,
                        last: at,
                    });
                }
            }
            if !intact {
                done.push(*strip);
            }
        }
        for (x0, x1) in blanks {
            add(Strip {
                x0,
                x1,
                first: at,
                last: at,
            });
        }
        // Keep the tallest if a page is all confetti.
        if next.len() > MAX_ACTIVE {
            next.sort_by_key(|strip| strip.first);
            next.truncate(MAX_ACTIVE);
        }
        active = next;
    }
    done.extend(active);
    done.retain(|strip| {
        strip.x0.is_finite()
            && strip.x1.is_finite()
            && strip.last - strip.first + 1 >= MIN_COLUMN_LINES
    });
    done
}

/// Decides whether a strip separates two columns of prose, and scores it by
/// the number of lines on its shorter side. Table columns, line numbers, page
/// numbers and trailing comments leave blank strips too, and must stay put.
fn judge(strip: &Strip, rows: &[Vec<Fragment>], em: f32) -> Option<(usize, Gutter)> {
    let beside = |row: &[Fragment]| {
        let left = row.iter().rev().find(|f| f.end <= strip.x0 + 0.01).copied();
        let right = row.iter().find(|f| f.start >= strip.x1 - 0.01).copied();
        (left, right)
    };
    let mut span: Vec<(Option<Fragment>, Option<Fragment>)> = rows
        .get(strip.first..=strip.last)?
        .iter()
        .map(|row| beside(row))
        .collect();
    trim_strays(&mut span, em);

    let (left, right): (Vec<_>, Vec<_>) = span.iter().copied().unzip();
    let left = Side::measure(&left.into_iter().flatten().collect::<Vec<_>>())?;
    let right = Side::measure(&right.into_iter().flatten().collect::<Vec<_>>())?;
    let lines = left.lines.min(right.lines);
    if lines < MIN_COLUMN_LINES || (left.mono && right.mono) {
        return None;
    }
    let prose = |side: &Side| side.chars >= 14 && side.fill >= 0.6;
    // An index has short, ragged entries, but fills the page with them.
    let index = |side: &Side| side.chars >= 5 && side.lines >= 20;
    let is_index = index(&left) && index(&right) && span.len() * 3 >= rows.len() * 2;
    if !(prose(&left) && prose(&right) || is_index) {
        return None;
    }
    let bases = || {
        span.iter()
            .flat_map(|(left, right)| [left, right])
            .filter_map(|side| side.map(|f| f.base))
    };
    Some((
        lines,
        Gutter {
            x0: strip.x0,
            x1: strip.x1,
            top: bases().fold(f32::INFINITY, f32::min) - em * 0.1,
            bottom: bases().fold(f32::NEG_INFINITY, f32::max) + em * 0.1,
        },
    ))
}

/// Drops one-sided rows that stand apart at either end of a strip: a running
/// header or footer that happens to miss the gutter.
fn trim_strays(span: &mut Vec<(Option<Fragment>, Option<Fragment>)>, em: f32) {
    let base = |row: &(Option<Fragment>, Option<Fragment>)| {
        row.0.or(row.1).map_or(0.0, |fragment| fragment.base)
    };
    let one_sided = |row: &(Option<Fragment>, Option<Fragment>)| row.0.is_none() || row.1.is_none();
    while let [first, second, ..] = span.as_slice()
        && one_sided(first)
        && base(second) - base(first) > em * 2.0
    {
        span.remove(0);
    }
    while let [.., before, last] = span.as_slice()
        && one_sided(last)
        && base(last) - base(before) > em * 2.0
    {
        span.pop();
    }
}

struct Side {
    lines: usize,
    /// Typical characters per line.
    chars: usize,
    /// Typical line width relative to the widest.
    fill: f32,
    mono: bool,
}

impl Side {
    fn measure(fragments: &[Fragment]) -> Option<Self> {
        let widest = fragments
            .iter()
            .map(|f| f.end - f.start)
            .fold(0.0, f32::max);
        let width = median(fragments.iter().map(|f| f.end - f.start).collect())?;
        let chars = median(fragments.iter().map(|f| count(f.chars)).collect())?;
        Some(Self {
            lines: fragments.len(),
            chars: index(chars),
            fill: width / widest.max(0.1),
            mono: fragments.iter().filter(|f| f.mono).count() * 2 > fragments.len(),
        })
    }
}

fn median(mut values: Vec<f32>) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    let middle = values.len() / 2;
    let (_, value, _) = values.select_nth_unstable_by(middle, f32::total_cmp);
    Some(*value)
}

/// Builds a line from the atoms of one row.
fn assemble(
    row: &[Atom],
    chars: &[RawChar],
    faces: &[Face],
    flow: Flow,
    region: usize,
) -> Option<Line> {
    let size = dominant_size(row)?;
    let gap = word_gap(row, chars);
    let mut words: Vec<Word> = Vec::new();
    let mut previous: Option<&Atom> = None;
    for atom in row {
        let is_restrike = previous.is_some_and(|other| {
            other.len() == atom.len()
                && (atom.start - other.start).abs() < atom.size * 0.12
                && chars[other.chars.clone()]
                    .iter()
                    .zip(&chars[atom.chars.clone()])
                    .all(|(a, b)| a.ch == b.ch)
        });
        if is_restrike {
            continue;
        }
        let placed = chars[atom.chars.clone()].iter().map(|c| PlacedChar {
            ch: c.ch,
            start: c.start,
            end: c.end,
        });
        match words.last_mut() {
            Some(word) if !atom.spaced && atom.start - word.end < gap * atom.size => {
                for c in placed {
                    merge_char(&mut word.chars, c);
                }
                word.end = word.end.max(atom.end);
            }
            _ => words.push(Word {
                chars: placed.collect(),
                start: atom.start,
                end: atom.end,
            }),
        }
        previous = Some(atom);
    }
    reorder_rtl(&mut words);

    let main = row
        .iter()
        .filter(|atom| (atom.size - size).abs() < size * 0.1)
        .max_by_key(|atom| atom.len())?;
    let total: usize = row.iter().map(Atom::len).sum();
    let share = |pick: fn(&Face) -> bool| {
        let matching: usize = row
            .iter()
            .filter(|atom| faces.get(usize::from(atom.face)).is_some_and(pick))
            .map(Atom::len)
            .sum();
        matching * 10 >= total * 8
    };
    // Line numbers beside code are smaller, and in any font.
    let opening = row
        .iter()
        .find(|atom| (atom.size - size).abs() < size * 0.1)
        .and_then(|atom| faces.get(usize::from(atom.face)));
    Some(Line {
        flow,
        start: words.iter().map(|w| w.start).fold(f32::INFINITY, f32::min),
        end: words
            .iter()
            .map(|w| w.end)
            .fold(f32::NEG_INFINITY, f32::max),
        base: main.base,
        size,
        bold: share(|face| face.bold),
        // Not a sentence that ends in a long address.
        mono: share(|face| face.mono) && opening.is_some_and(|face| face.mono),
        region,
        words,
    })
}

/// The size most of the row's characters are set in.
fn dominant_size(row: &[Atom]) -> Option<f32> {
    let mut sizes: Vec<(i32, usize)> = Vec::new();
    for atom in row {
        let bucket = cell(atom.size * 4.0);
        match sizes.iter_mut().find(|(size, _)| *size == bucket) {
            Some((_, total)) => *total += atom.len(),
            None => sizes.push((bucket, atom.len())),
        }
    }
    let (bucket, _) = sizes
        .into_iter()
        .max_by_key(|(size, total)| (*total, *size))?;
    row.iter()
        .map(|atom| atom.size)
        .find(|size| cell(size * 4.0) == bucket)
}

/// The gap, in ems, that ends a word on this row. Letterspaced headings put a
/// gap after every letter, so there the threshold moves above the tracking.
fn word_gap(row: &[Atom], chars: &[RawChar]) -> f32 {
    // Dot leaders are evenly spaced as well, and say nothing about the words.
    // Neither do single digits, which are more likely a row of numbers.
    let is_any =
        |atom: &Atom, test: fn(char) -> bool| chars[atom.chars.clone()].iter().any(|c| test(c.ch));
    let letters: Vec<&Atom> = row
        .iter()
        .filter(|atom| is_any(atom, char::is_alphanumeric))
        .collect();
    let singles = letters.iter().filter(|atom| atom.len() == 1).count();
    let alphabetic = letters
        .iter()
        .filter(|atom| is_any(atom, char::is_alphabetic))
        .count();
    if alphabetic < 5 || singles * 10 < letters.len() * 8 || alphabetic * 2 < letters.len() {
        return WORD_GAP;
    }
    let gaps: Vec<f32> = letters
        .windows(2)
        .map(|pair| (pair[1].start - pair[0].end) / pair[1].size)
        .collect();
    match median(gaps) {
        Some(tracking) if tracking > WORD_GAP && tracking < 0.8 => tracking * 1.6,
        _ => WORD_GAP,
    }
}

/// Appends a character, folding an accent that was drawn over its letter back
/// into one. TeX sets `é` as an acute accent and an `e` in the same spot.
fn merge_char(chars: &mut Vec<PlacedChar>, next: PlacedChar) {
    if let Some(last) = chars.last_mut() {
        let overlap = last.end.min(next.end) - last.start.max(next.start);
        let narrower = (last.end - last.start).min(next.end - next.start);
        if overlap > narrower * 0.5 {
            let composed = combining(last.ch)
                .and_then(|mark| compose(next.ch, mark))
                .or_else(|| combining(next.ch).and_then(|mark| compose(last.ch, mark)));
            if let Some(ch) = composed {
                last.ch = ch;
                last.start = last.start.min(next.start);
                last.end = last.end.max(next.end);
                return;
            }
        }
    }
    chars.push(next);
}

/// The combining form of a spacing accent.
fn combining(accent: char) -> Option<char> {
    Some(match accent {
        '`' => '\u{300}',
        '\u{B4}' => '\u{301}',
        '^' | '\u{2C6}' => '\u{302}',
        '~' | '\u{2DC}' => '\u{303}',
        '\u{AF}' | '\u{2C9}' => '\u{304}',
        '\u{2D8}' => '\u{306}',
        '\u{2D9}' => '\u{307}',
        '\u{A8}' => '\u{308}',
        '\u{2DA}' => '\u{30A}',
        '\u{2DD}' => '\u{30B}',
        '\u{2C7}' => '\u{30C}',
        '\u{B8}' => '\u{327}',
        '\u{2DB}' => '\u{328}',
        _ => return None,
    })
}

/// Puts a line of Hebrew or Arabic, assembled left to right, into the order it
/// is read. Numbers and Latin words inside it keep their direction.
fn reorder_rtl(words: &mut [Word]) {
    let is_rtl_word = |word: &Word| word.chars.iter().any(|c| prose::is_rtl(c.ch));
    let rtl = words.iter().filter(|word| is_rtl_word(word)).count();
    if rtl == 0 {
        return;
    }
    for word in words.iter_mut().filter(|word| is_rtl_word(word)) {
        word.chars.reverse();
        restore_ltr_runs(&mut word.chars);
    }
    if rtl * 2 >= words.len() {
        words.reverse();
        for run in words.chunk_by_mut(|a, b| is_rtl_word(a) == is_rtl_word(b)) {
            if !is_rtl_word(&run[0]) {
                run.reverse();
            }
        }
    }
}

/// Turns the numbers and Latin letters in a reversed word back around, such as
/// the year in a Hebrew "in-1948".
fn restore_ltr_runs(chars: &mut [PlacedChar]) {
    let is_digit = |index: usize| chars.get(index).is_some_and(|c| c.ch.is_numeric());
    let is_ltr: Vec<bool> = chars
        .iter()
        .enumerate()
        .map(|(index, c)| match c.ch {
            // Part of the number if there are digits on both sides.
            '.' | ',' | ':' | '/' => index > 0 && is_digit(index - 1) && is_digit(index + 1),
            ch => ch.is_alphanumeric() && !prose::is_rtl(ch),
        })
        .collect();
    let mut rest = chars;
    for run in is_ltr.chunk_by(|a, b| a == b) {
        let (head, tail) = rest.split_at_mut(run.len());
        if run[0] {
            head.reverse();
        }
        rest = tail;
    }
}
