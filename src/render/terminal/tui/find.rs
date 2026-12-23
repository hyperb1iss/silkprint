//! Search within a laid-out document.

use unicode_width::UnicodeWidthChar;

use crate::render::terminal::lines::Line;

/// A stretch of cells on one line: `start..end` in display columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stretch {
    pub(super) line: usize,
    pub(super) start: usize,
    pub(super) end: usize,
}

/// One hit. It covers several stretches when it wraps across lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Match {
    pub(super) stretches: Vec<Stretch>,
}

impl Match {
    pub(super) fn line(&self) -> usize {
        self.stretches.first().map_or(0, |stretch| stretch.line)
    }
}

struct Cell {
    ch: char,
    line: usize,
    col: usize,
    width: usize,
}

/// Every occurrence of `query`, in document order.
///
/// Case-insensitive unless the query has an uppercase letter. Lines that only
/// wrapped are searched as the one line they came from, and gutters, bullets,
/// and padding are never matched.
pub(super) fn find(lines: &[Line], query: &str) -> Vec<Match> {
    let exact = query.chars().any(char::is_uppercase);
    let fold = |ch: char| {
        if ch.is_whitespace() {
            ' '
        } else if exact {
            ch
        } else {
            ch.to_lowercase().next().unwrap_or(ch)
        }
    };
    let needle: Vec<char> = query.chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut cells: Vec<Cell> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if let Some(glue) = line.glue {
            cells.extend(glue.chars().map(|ch| Cell {
                ch: fold(ch),
                line: idx,
                col: 0,
                width: 0,
            }));
        } else {
            scan(&cells, &needle, &mut out);
            cells.clear();
        }
        let mut col = 0;
        for run in &line.runs {
            if run.decor {
                col += run.width();
                continue;
            }
            for ch in run.text.chars() {
                let width = ch.width().unwrap_or(0);
                cells.push(Cell {
                    ch: fold(ch),
                    line: idx,
                    col,
                    width,
                });
                col += width;
            }
        }
    }
    scan(&cells, &needle, &mut out);
    out
}

fn scan(cells: &[Cell], needle: &[char], out: &mut Vec<Match>) {
    let mut at = 0;
    while at + needle.len() <= cells.len() {
        let hit = &cells[at..at + needle.len()];
        if hit.iter().zip(needle).all(|(cell, ch)| cell.ch == *ch) {
            out.push(Match {
                stretches: stretches(hit),
            });
            at += needle.len();
        } else {
            at += 1;
        }
    }
}

fn stretches(cells: &[Cell]) -> Vec<Stretch> {
    let mut out: Vec<Stretch> = Vec::new();
    for cell in cells.iter().filter(|cell| cell.width > 0) {
        let end = cell.col + cell.width;
        match out.last_mut() {
            Some(last) if last.line == cell.line => last.end = end,
            _ => out.push(Stretch {
                line: cell.line,
                start: cell.col,
                end,
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::terminal::lines::Run;
    use crate::render::terminal::style::Style;

    fn text(text: &str) -> Line {
        Line::of(vec![Run::text(text, Style::default(), None)])
    }

    fn wrapped(content: &str) -> Line {
        Line {
            glue: Some(" "),
            ..text(content)
        }
    }

    #[test]
    fn lowercase_queries_ignore_case_and_uppercase_ones_do_not() {
        let lines = [text("Silk silk SILK")];
        assert_eq!(find(&lines, "silk").len(), 3);
        assert_eq!(find(&lines, "Silk").len(), 1);
    }

    #[test]
    fn a_phrase_is_found_across_a_soft_wrap() {
        let lines = [text("the quick brown"), wrapped("fox jumps")];
        let hits = find(&lines, "brown fox");
        assert_eq!(
            hits[0].stretches,
            [
                Stretch {
                    line: 0,
                    start: 10,
                    end: 15
                },
                Stretch {
                    line: 1,
                    start: 0,
                    end: 3
                },
            ]
        );
    }

    #[test]
    fn separate_paragraphs_do_not_run_together() {
        assert_eq!(find(&[text("brown"), text("fox")], "brown fox").len(), 0);
    }

    #[test]
    fn decoration_offsets_columns_but_never_matches() {
        let mut line = text("bar");
        line.prepend(Run::decor("| ", Style::default()));
        assert_eq!(find(std::slice::from_ref(&line), "|").len(), 0);
        assert_eq!(find(&[line], "bar")[0].stretches[0].start, 2);
    }

    #[test]
    fn wide_characters_report_display_columns() {
        let hit = &find(&[text("日本語 text")], "text")[0];
        assert_eq!(hit.stretches[0].start, 7);
    }
}
