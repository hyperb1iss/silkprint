//! Search within a laid-out document.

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

/// A character, and the cells of the glyph it's part of.
struct Letter {
    ch: char,
    line: usize,
    start: usize,
    end: usize,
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
    let mut text: Vec<Letter> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if let Some(glue) = line.glue {
            text.extend(glue.chars().map(|ch| Letter {
                ch: fold(ch),
                line: idx,
                start: 0,
                end: 0,
            }));
        } else {
            scan(&text, &needle, &mut out);
            text.clear();
        }
        for cell in line.cells().filter(|cell| !cell.run.decor) {
            text.extend(cell.text.chars().map(|ch| Letter {
                ch: fold(ch),
                line: idx,
                start: cell.cols.start,
                end: cell.cols.end,
            }));
        }
    }
    scan(&text, &needle, &mut out);
    out
}

fn scan(text: &[Letter], needle: &[char], out: &mut Vec<Match>) {
    let mut at = 0;
    while at + needle.len() <= text.len() {
        let hit = &text[at..at + needle.len()];
        if hit.iter().zip(needle).all(|(letter, ch)| letter.ch == *ch) {
            out.push(Match {
                stretches: stretches(hit),
            });
            at += needle.len();
        } else {
            at += 1;
        }
    }
}

fn stretches(text: &[Letter]) -> Vec<Stretch> {
    let mut out: Vec<Stretch> = Vec::new();
    for letter in text.iter().filter(|letter| letter.end > letter.start) {
        match out.last_mut() {
            Some(last) if last.line == letter.line => last.end = letter.end,
            _ => out.push(Stretch {
                line: letter.line,
                start: letter.start,
                end: letter.end,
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
        // One glyph of five characters, two cells wide.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let lines = [text(&format!("{family} text"))];
        assert_eq!(find(&lines, "text")[0].stretches[0].start, 3);
        let hit = &find(&lines, family)[0].stretches[0];
        assert_eq!((hit.start, hit.end), (0, 2));
    }
}
