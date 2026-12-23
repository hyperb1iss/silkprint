//! Decides which line breaks are real and which are just where the page ended.

use super::layout::{Line, PlacedChar, Word};

/// How a line connects to the one after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Join {
    /// The break is part of the text.
    Break,
    /// The sentence continues after a space.
    Space,
    /// A word continues: drop the hyphen at the end of the line.
    Hyphen,
    /// The text continues with nothing in between, as in CJK or after a dash
    /// that belongs there.
    Tight,
}

/// Works out the join after every line. The last one is always a break.
pub(super) fn joins(lines: &[Line]) -> Vec<Join> {
    let tabular = tabular_rows(lines);
    let body = body_size(lines);
    let mut out = Vec::with_capacity(lines.len());
    for region in lines.chunk_by(|a, b| a.region == b.region) {
        let first = out.len();
        for range in blocks(region) {
            let block = &region[range.clone()];
            let marks = &tabular[first + range.start..first + range.end];
            out.extend(block_joins(block, marks, &Margin::of(block, region, body)));
        }
        // A sentence may run on into the next column.
        if let (Some(join), Some(last), Some(next)) = (
            out.last_mut(),
            region.last(),
            lines.get(first + region.len()),
        ) && !(last.mono || next.mono)
            && similar_size(last, next)
        {
            let continues =
                first_char(next).is_some_and(char::is_lowercase) && !ends_sentence(last);
            *join = if continues {
                glue_lines(last, next)
            } else {
                Join::Break
            };
        }
    }
    out
}

/// Marks lines that are rows of a table: cells set far apart, next to another
/// such line. Joining those into a paragraph would turn data into soup.
pub(super) fn tabular_rows(lines: &[Line]) -> Vec<bool> {
    let spread: Vec<bool> = lines
        .iter()
        .map(|line| {
            !line.mono
                && !starts_bullet(line)
                && !has_leader(line_chars(line))
                && widest_gap(line) > 1.6
        })
        .collect();
    (0..lines.len())
        .map(|at| {
            let beside = |other: usize| {
                spread.get(other) == Some(&true)
                    && lines[at].region == lines[other].region
                    && (lines[at].base - lines[other].base).abs() < lines[at].size * 3.0
            };
            spread[at] && (beside(at + 1) || at.checked_sub(1).is_some_and(beside))
        })
        .collect()
}

/// The widest space between two words, in ems.
fn widest_gap(line: &Line) -> f32 {
    line.words
        .windows(2)
        .map(|pair| (pair[1].start - pair[0].end) / line.size)
        .fold(0.0, f32::max)
}

/// Dot leaders, as in a table of contents. Spaces between the dots do not
/// matter, and an ellipsis is too short to count.
pub(super) fn has_leader(text: impl Iterator<Item = char>) -> bool {
    let mut run = 0;
    text.filter(|ch| *ch != ' ').any(|ch| {
        run = if is_leader(ch) { run + 1 } else { 0 };
        run >= 5
    })
}

pub(super) fn is_leader(ch: char) -> bool {
    matches!(ch, '.' | '\u{B7}' | '\u{2026}')
}

fn line_chars(line: &Line) -> impl DoubleEndedIterator<Item = char> {
    line.words.iter().flat_map(|w| w.chars.iter().map(|c| c.ch))
}

fn similar_size(a: &Line, b: &Line) -> bool {
    (a.size - b.size).abs() < a.size.max(b.size) * 0.08
}

/// Splits a column into runs of evenly spaced lines in one size.
fn blocks(region: &[Line]) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    let mut pitch = 0.0;
    let leading = leading(region);
    for (at, line) in region.iter().enumerate() {
        if let (Some(block), Some(previous)) = (out.last_mut(), at.checked_sub(1)) {
            let previous = &region[previous];
            let step = line.base - previous.base;
            let is_even = if block.len() > 1 {
                step < pitch * 1.25
            } else {
                step < (line.size * 1.9).max(leading * 1.1)
            };
            let belongs = (similar_size(line, previous) && line.mono == previous.mono)
                || cuts_address(previous, line);
            if is_even && step > 0.0 && belongs {
                // The tightest step so far is the leading of this block.
                pitch = if block.len() > 1 {
                    step.min(pitch)
                } else {
                    step
                };
                block.end = at + 1;
                continue;
            }
        }
        out.push(at..at + 1);
    }
    out
}

/// The line spacing of a column, if it is set evenly; otherwise zero. Theses
/// and drafts are often double-spaced, which by itself looks like a gap.
fn leading(region: &[Line]) -> f32 {
    let mut steps: Vec<f32> = region
        .windows(2)
        .filter(|pair| similar_size(&pair[0], &pair[1]))
        .map(|pair| (pair[1].base - pair[0].base) / pair[1].size)
        .filter(|step| (0.8..3.2).contains(step))
        .collect();
    steps.sort_by(f32::total_cmp);
    let Some(median) = steps.get(steps.len() / 2).copied() else {
        return 0.0;
    };
    let even = steps
        .iter()
        .filter(|step| (*step - median).abs() < 0.08)
        .count();
    if steps.len() >= 3 && even * 2 > steps.len() {
        median * region.first().map_or(0.0, |line| line.size)
    } else {
        0.0
    }
}

/// The size most of a page is set in.
fn body_size(lines: &[Line]) -> f32 {
    let mut sizes: Vec<(f32, usize)> = lines
        .iter()
        .map(|line| (line.size, line_chars(line).count()))
        .collect();
    sizes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = sizes.iter().map(|(_, chars)| chars).sum::<usize>() / 2;
    let mut seen = 0;
    sizes
        .into_iter()
        .find(|(_, chars)| {
            seen += chars;
            seen > half
        })
        .map_or(0.0, |(size, _)| size)
}

/// Where the lines of a block would wrap.
struct Margin {
    left: f32,
    right: f32,
    /// Enough lines reach the right edge to know that this is where it is. A
    /// slide with four short points only has a longest one.
    is_certain: bool,
}

impl Margin {
    fn of(block: &[Line], region: &[Line], body: f32) -> Self {
        let left = block.iter().map(|l| l.start).fold(f32::INFINITY, f32::min);
        let right = block
            .iter()
            .map(|l| l.end)
            .fold(f32::NEG_INFINITY, f32::max);
        let full = block
            .iter()
            .filter(|line| line.end - line.start > (right - left) * 0.75)
            .count();
        // Lines this short are names or table cells, one to a line, more often
        // than a paragraph.
        let is_list = |width: f32| width < block[0].size * 12.0;
        if block.len() >= 3 && full * 2 >= block.len() {
            let reaching = block
                .iter()
                .filter(|line| line.end > right - line.size * 3.0)
                .count();
            return Self {
                left,
                right,
                is_certain: reaching * 2 >= block.len() && !is_list(right - left),
            };
        }

        // Too short to tell: look at the rest of the column, ignoring the odd
        // table or header that sticks out.
        let first = &block[0];
        let mut ends: Vec<f32> = region
            .iter()
            .filter(|line| similar_size(line, first))
            .map(|line| line.end)
            .collect();
        ends.sort_by(f32::total_cmp);
        let typical = ends.get(ends.len() * 9 / 10).copied().unwrap_or(right);
        let right = typical.max(right);
        let reaching = ends
            .iter()
            .filter(|end| **end > right - first.size * 3.0)
            .count();
        Self {
            left,
            right,
            // Titles wrap wherever they please, and lists of points are rarely
            // as wide as a page of prose.
            is_certain: (reaching >= 4 && !is_list(right - left))
                || first.size > body * 1.12
                || right - left > first.size * 32.0,
        }
    }
}

fn block_joins(block: &[Line], tabular: &[bool], margin: &Margin) -> Vec<Join> {
    let mut out = Vec::with_capacity(block.len());
    let mut paragraph = 0;
    for (at, line) in block.iter().enumerate() {
        let Some(next) = block.get(at + 1) else {
            out.push(Join::Break);
            break;
        };
        // Code can have addresses too, but only prose wraps them.
        if (!line.mono || at > paragraph) && cuts_address(line, next) && wrapped(line, next, margin)
        {
            out.push(Join::Tight);
            continue;
        }
        let continues = !line.mono
            && !tabular[at]
            && !tabular[at + 1]
            && !has_leader(line_chars(line))
            && !(starts_item(next)
                && (starts_bullet(next) || is_loose(line))
                && !names(line, next))
            && !(starts_section(next)
                && (starts_section(line) || starts_item(line) || has_leader(line_chars(next))))
            && wrapped(line, next, margin)
            && !is_indented(block, paragraph, at);
        if continues {
            out.push(glue_lines(line, next));
        } else {
            out.push(Join::Break);
            paragraph = at + 1;
        }
    }
    out
}

/// Whether the break after `line` was forced: the next word would not have fit.
fn wrapped(line: &Line, next: &Line, margin: &Margin) -> bool {
    let Some(word) = next.words.first() else {
        return false;
    };
    let middle = |l: &Line| f32::midpoint(l.start, l.end);
    let is_centered = (middle(line) - middle(next)).abs() < line.size * 0.5
        && (line.start - next.start).abs() > line.size;
    let room = if is_centered {
        (margin.right - margin.left) - (line.end - line.start)
    } else {
        margin.right - line.end
    };
    let needed = word.end - word.start + line.size * 0.25;
    // Ragged-right setters leave a little room now and then rather than break
    // badly, and then the sentence visibly carries on.
    if carries_on(line, next) {
        room < needed + line.size * 4.0
    } else {
        margin.is_certain && room < needed + line.size * 0.5
    }
}

/// Whether a web address was too long for `line` and goes on in `next`.
fn cuts_address(line: &Line, next: &Line) -> bool {
    let text = |word: &Word| -> String { word.chars.iter().map(|c| c.ch).collect() };
    let (Some(last), Some(first)) = (line.words.last(), next.words.first()) else {
        return false;
    };
    let (last, first) = (text(last), text(first));
    let is_address = ["http://", "https://", "www.", "doi.org/"]
        .iter()
        .any(|start| last.contains(start))
        // The rest of one that takes up more than two lines.
        || (line.words.len() == 1 && last.contains('/'));
    if last.ends_with("http:") || last.ends_with("https:") {
        return first.starts_with('/');
    }
    // A word that follows an address looks like a word.
    let is_piece = first
        .trim_end_matches(['.', ',', ';', ')'])
        .contains(|c: char| c.is_ascii_digit() || "/._-=&?%#~".contains(c));
    is_address && (next.mono || is_piece || last.ends_with(['/', '-', '_', '=', '?', '&']))
}

fn carries_on(line: &Line, next: &Line) -> bool {
    // Web addresses are lowercase wherever they are.
    let is_address = next.words.first().is_some_and(|word| {
        let start: String = word.chars.iter().take(4).map(|c| c.ch).collect();
        matches!(start.as_str(), "www." | "http")
    });
    !ends_sentence(line) && !is_address && first_char(next).is_some_and(char::is_lowercase)
}

/// Whether the line after `at` starts a new paragraph by its indentation.
fn is_indented(block: &[Line], paragraph: usize, at: usize) -> bool {
    let (line, next) = (&block[at], &block[at + 1]);
    let indent = |a: &Line, b: &Line| (b.start - a.start) / line.size;
    let step = indent(line, next);
    if at == paragraph {
        // The second line of a paragraph may hang to the right of the first or
        // return to the left of it; only the third line tells those from a new
        // indented paragraph.
        return step > 0.8
            && !starts_item(line)
            && !carries_on(line, next)
            && match block.get(at + 2) {
                Some(third) => indent(line, third).abs() < 0.4,
                None => ends_sentence(line),
            };
    }
    // Further in, or back out past a hanging indent, is a new paragraph.
    step > 0.8 || step < -0.8
}

fn glue_lines(line: &Line, next: &Line) -> Join {
    let mut tail = line_chars(line).rev();
    match (tail.next(), first_char(next)) {
        (Some(last), Some(first)) => glue(tail.next(), last, first),
        _ => Join::Space,
    }
}

/// How two halves of a sentence connect, given the characters at the seam.
pub(super) fn glue(before: Option<char>, last: char, first: char) -> Join {
    match last {
        '-' | '\u{2010}' if before.is_some_and(char::is_alphabetic) => {
            if first.is_lowercase() {
                Join::Hyphen
            } else {
                Join::Tight
            }
        }
        '/' | '\u{2014}' => Join::Tight,
        _ if is_cjk(last) && is_cjk(first) => Join::Tight,
        _ => Join::Space,
    }
}

/// Letters that are read from right to left. Arabic digits are not.
pub(super) fn is_rtl(ch: char) -> bool {
    matches!(ch, '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
        && !ch.is_numeric()
}

/// Scripts written without spaces between words.
pub(super) fn is_cjk(ch: char) -> bool {
    matches!(ch,
        '\u{3000}'..='\u{30FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FF00}'..='\u{FFEF}'
        | '\u{20000}'..='\u{3FFFF}')
}

fn first_char(line: &Line) -> Option<char> {
    line.words.first()?.chars.first().map(|c| c.ch)
}

fn ends_sentence(line: &Line) -> bool {
    line.words
        .last()
        .and_then(|word| {
            word.chars
                .iter()
                .rev()
                .map(|c| c.ch)
                .find(|c| !is_closing(*c))
        })
        .is_some_and(|ch| matches!(ch, '.' | '!' | '?' | ':' | '\u{3002}'))
}

fn is_closing(ch: char) -> bool {
    matches!(
        ch,
        ')' | ']' | '"' | '\'' | '\u{201D}' | '\u{2019}' | '\u{BB}'
    )
}

/// A line that could be the last of its paragraph.
fn is_loose(line: &Line) -> bool {
    ends_sentence(line)
        || line
            .words
            .last()
            .and_then(|w| w.chars.last())
            .is_some_and(|c| matches!(c.ch, ';' | ','))
        || starts_item(line)
}

fn is_bullet(ch: char) -> bool {
    matches!(
        ch,
        '\u{2022}'
            | '\u{2023}'
            | '\u{25E6}'
            | '\u{2043}'
            | '\u{2219}'
            | '\u{25AA}'
            | '\u{25AB}'
            | '\u{25A0}'
            | '\u{25A1}'
            | '\u{25CF}'
            | '\u{25CB}'
            | '\u{25B6}'
            | '\u{25B8}'
            | '\u{25BA}'
            | '\u{27A2}'
            | '\u{2756}'
    )
}

/// Whether the first word of a line is a bullet, given the gap after it in
/// ems. Characters with other uses only count when set off like one.
pub(super) fn is_bullet_mark(mark: &str, gap: f32) -> bool {
    let mut chars = mark.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return false;
    };
    match ch {
        '-' | '\u{2013}' | '\u{2014}' | '*' => gap > 0.4,
        // Word draws hollow bullets with the letter o, and symbol fonts often
        // have no usable encoding.
        'o' | '\u{FFFD}' => gap > 0.8,
        _ => is_bullet(ch),
    }
}

fn starts_bullet(line: &Line) -> bool {
    match line.words.as_slice() {
        [mark, text, ..] => {
            let gap = (text.start - mark.end) / line.size;
            let mark: String = mark.chars.iter().map(|c| c.ch).collect();
            is_bullet_mark(&mark, gap)
        }
        _ => first_char(line).is_some_and(is_bullet),
    }
}

/// Starts with a bullet or an enumerator such as `3.`, `(b)`, `iv)` or `[12]`.
fn starts_item(line: &Line) -> bool {
    if starts_bullet(line) {
        return true;
    }
    let [mark, _, ..] = line.words.as_slice() else {
        return false;
    };
    let mark: String = mark.chars.iter().map(|c| c.ch).collect();
    is_enumerator(&mark)
}

/// The capital letter in front of a line that starts like `W. Zaremba`.
fn initial(line: &Line) -> Option<char> {
    match line.words.first()?.chars.as_slice() {
        [letter, dot] if letter.ch.is_ascii_uppercase() && dot.ch == '.' => Some(letter.ch),
        _ => None,
    }
}

/// Whether `next` starts with somebody's initial, in a list of names, rather
/// than being item `W.` of something.
fn names(line: &Line, next: &Line) -> bool {
    let Some(letter) = initial(next) else {
        return false;
    };
    let is_next_item =
        initial(line).is_some_and(|before| u32::from(letter) == u32::from(before) + 1);
    !is_next_item && !ends_sentence(line)
}

/// Starts with a nested section number such as `3.1`.
fn starts_section(line: &Line) -> bool {
    line.words.len() > 1
        && line.words.first().is_some_and(|word| {
            let is_digit = |c: &PlacedChar| c.ch.is_ascii_digit();
            word.chars.first().is_some_and(is_digit)
                && word.chars.iter().any(|c| c.ch == '.')
                && word.chars.iter().all(|c| is_digit(c) || c.ch == '.')
        })
}

fn is_enumerator(mark: &str) -> bool {
    if let Some(label) = mark.strip_prefix('[').and_then(|m| m.strip_suffix(']')) {
        return (1..=8).contains(&label.len());
    }
    let Some(label) = mark.strip_suffix(['.', ')']) else {
        return false;
    };
    let label = label.strip_prefix('(').unwrap_or(label);
    let digits = label.chars().all(|c| c.is_ascii_digit());
    let roman = label.chars().all(|c| matches!(c, 'i' | 'v' | 'x'));
    match label.len() {
        1 => label.chars().all(|c| c.is_ascii_alphanumeric()),
        2..=3 => digits || roman,
        4 => roman,
        _ => false,
    }
}
