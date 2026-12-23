//! Mouse selection: which cells are selected, and the text they stand for.

use crate::render::terminal::lines::Line;

use super::find::Stretch;

/// A cell in the document: line index and display column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Point {
    pub(super) line: usize,
    pub(super) col: usize,
}

/// A selection covers both of its ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Selection {
    pub(super) anchor: Point,
    pub(super) head: Point,
}

impl Selection {
    fn ordered(&self) -> (Point, Point) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// The selected cells of `line`, skipping gutters and padding.
    pub(super) fn on_line(&self, idx: usize, line: &Line) -> Option<Stretch> {
        let (from, to) = self.ordered();
        if !(from.line..=to.line).contains(&idx) {
            return None;
        }
        let (text_start, text_end) = text_extent(line)?;
        let start = if idx == from.line { from.col } else { 0 }.max(text_start);
        let end = if idx == to.line { to.col + 1 } else { text_end }.min(text_end);
        (start < end).then_some(Stretch {
            line: idx,
            start,
            end,
        })
    }

    /// The document text under the selection, with wrapped lines rejoined.
    pub(super) fn text(&self, lines: &[Line]) -> String {
        let (from, to) = self.ordered();
        let mut out = String::new();
        for (idx, line) in lines.iter().enumerate().take(to.line + 1).skip(from.line) {
            if idx > from.line {
                out.push_str(line.glue.unwrap_or("\n"));
            }
            if let Some(stretch) = self.on_line(idx, line) {
                push_cells(&mut out, line, stretch);
            }
        }
        out.trim_matches('\n').to_string()
    }
}

/// First and one-past-last column holding document text.
fn text_extent(line: &Line) -> Option<(usize, usize)> {
    let mut extent: Option<(usize, usize)> = None;
    let mut col = 0;
    for run in &line.runs {
        let end = col + run.width();
        if !run.decor && end > col {
            extent = Some((extent.map_or(col, |(start, _)| start), end));
        }
        col = end;
    }
    extent
}

fn push_cells(out: &mut String, line: &Line, stretch: Stretch) {
    for cell in line.cells() {
        if !cell.run.decor && (stretch.start..stretch.end).contains(&cell.cols.start) {
            out.push_str(cell.text);
        }
    }
}

/// The word under `at`, for double clicks.
pub(super) fn word_at(lines: &[Line], at: Point) -> Option<Selection> {
    let line = lines.get(at.line)?;
    let is_word = |ch: char| ch.is_alphanumeric() || "_-./:@#~".contains(ch);
    let mut word: Option<(usize, usize)> = None;
    for cell in line.cells() {
        if !cell.run.decor && cell.text.starts_with(is_word) {
            word = Some((
                word.map_or(cell.cols.start, |(start, _)| start),
                cell.cols.end,
            ));
        } else if word.is_some_and(|(start, end)| (start..end).contains(&at.col)) {
            break;
        } else {
            word = None;
        }
    }
    let (start, end) = word.filter(|(start, end)| (*start..*end).contains(&at.col))?;
    Some(Selection {
        anchor: Point {
            line: at.line,
            col: start,
        },
        head: Point {
            line: at.line,
            col: end.saturating_sub(1),
        },
    })
}

/// The whole wrapped paragraph around `at`, for triple clicks.
pub(super) fn paragraph_at(lines: &[Line], at: Point) -> Option<Selection> {
    lines.get(at.line)?;
    let mut first = at.line;
    while first > 0 && lines[first].glue.is_some() {
        first -= 1;
    }
    let mut last = at.line;
    while lines.get(last + 1).is_some_and(|line| line.glue.is_some()) {
        last += 1;
    }
    let (start, _) = text_extent(&lines[first])?;
    let (_, end) = text_extent(&lines[last])?;
    Some(Selection {
        anchor: Point {
            line: first,
            col: start,
        },
        head: Point {
            line: last,
            col: end.saturating_sub(1),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::terminal::lines::Run;
    use crate::render::terminal::style::Style;

    fn line(gutter: &str, text: &str, glue: Option<&'static str>) -> Line {
        Line {
            glue,
            ..Line::of(vec![
                Run::decor(gutter, Style::default()),
                Run::text(text, Style::default(), None),
                Run::decor("   ", Style::default()),
            ])
        }
    }

    fn select(from: (usize, usize), to: (usize, usize)) -> Selection {
        let point = |(line, col)| Point { line, col };
        Selection {
            anchor: point(from),
            head: point(to),
        }
    }

    #[test]
    fn copied_text_drops_gutters_and_rejoins_wraps() {
        let lines = [
            line("| ", "one two", None),
            line("| ", "three", Some(" ")),
            line("| ", "four", None),
        ];
        assert_eq!(select((0, 0), (2, 40)).text(&lines), "one two three\nfour");
    }

    #[test]
    fn emoji_take_the_cells_they_are_drawn_in() {
        for emoji in [
            "\u{2764}\u{fe0f}",
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
            "\u{1f1fa}\u{1f1f8}",
        ] {
            let lines = [line("", &format!("{emoji} alpha"), None)];
            assert_eq!(select((0, 3), (0, 7)).text(&lines), "alpha", "{emoji}");
            assert_eq!(select((0, 0), (0, 0)).text(&lines), emoji);
        }
    }

    #[test]
    fn dragging_backwards_selects_the_same_text() {
        let lines = [line("", "hello world", None)];
        assert_eq!(select((0, 4), (0, 0)).text(&lines), "hello");
        assert_eq!(select((0, 0), (0, 4)).text(&lines), "hello");
    }

    #[test]
    fn double_click_takes_a_word_and_triple_the_paragraph() {
        let lines = [
            line("  ", "see src/main.rs now", None),
            line("  ", "and later", Some(" ")),
        ];
        let word = word_at(&lines, Point { line: 0, col: 8 }).expect("word");
        assert_eq!(word.text(&lines), "src/main.rs");
        assert!(word_at(&lines, Point { line: 0, col: 5 }).is_none());
        // Words end where they end, whatever style comes next.
        let mut styled = line("", "hello ", None);
        styled
            .runs
            .insert(2, Run::text("world", Style::default(), None));
        let word = word_at(&[styled.clone()], Point { line: 0, col: 1 }).expect("word");
        assert_eq!(word.text(&[styled]), "hello");
        let all = paragraph_at(&lines, Point { line: 1, col: 3 }).expect("paragraph");
        assert_eq!(all.text(&lines), "see src/main.rs now and later");
    }
}
