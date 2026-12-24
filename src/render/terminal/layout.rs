//! Width-aware text layout helpers: measuring, sanitizing, and wrapping.

use std::borrow::Cow;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::model::{Mods, Role, Span};

/// Display width of a string in terminal cells.
pub fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Strip terminal control characters from untrusted content.
///
/// A markdown reader renders untrusted files, so any `ESC`/C0/C1/DEL bytes
/// embedded in the source (which could smuggle escape sequences like OSC 52
/// clipboard writes straight to the terminal) must be removed before the text
/// is interpolated into our own ANSI output. Tab is preserved.
pub fn sanitize(s: &str) -> Cow<'_, str> {
    if s.chars().any(is_unsafe_control) {
        Cow::Owned(s.chars().filter(|c| !is_unsafe_control(*c)).collect())
    } else {
        Cow::Borrowed(s)
    }
}

fn is_unsafe_control(c: char) -> bool {
    c.is_control() && c != '\t'
}

/// Truncate a string to at most `max` display cells, appending `ellipsis` if it
/// was shortened. Width-aware (handles wide glyphs).
pub fn truncate(s: &str, max: usize, ellipsis: &str) -> String {
    if display_width(s) <= max {
        return s.to_string();
    }
    let ell_w = display_width(ellipsis);
    let budget = max.saturating_sub(ell_w);
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > budget {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push_str(ellipsis);
    out
}

/// A unit of wrappable content. A word may be composed of pieces from several
/// adjacent spans (e.g. emphasized `italic` directly followed by a plain `,`),
/// which is exactly why wrapping operates on a token stream rather than
/// splitting each span independently — that preserved the original spacing.
enum Token {
    Word(Vec<Span>),
    Space,
    HardBreak,
}

/// One visual line produced by wrapping.
#[derive(Debug, Clone, Default)]
pub struct Wrapped {
    pub spans: Vec<Span>,
    /// Set when the line only broke because it ran out of room: the text that
    /// stood at the break, a space or nothing.
    pub glue: Option<&'static str>,
}

/// Wrap a run of styled spans into visual lines no wider than `width`.
///
/// Whitespace runs collapse to single spaces; a literal `\n` is a hard break.
/// Words with no separating whitespace stay glued together even across span
/// boundaries, so punctuation never drifts away from the word it follows. A
/// word wider than `width` is split only when `split_words` is set; otherwise
/// it overflows, which keeps long URLs copyable in piped output.
pub fn wrap(spans: &[Span], width: usize, split_words: bool) -> Vec<Wrapped> {
    let width = width.max(1);
    let mut lines: Vec<Wrapped> = Vec::new();
    let mut line = Wrapped::default();
    let mut line_w = 0usize;
    let mut pending_space = false;

    for token in tokenize(spans) {
        match token {
            Token::HardBreak => {
                lines.push(std::mem::take(&mut line));
                line_w = 0;
                pending_space = false;
            }
            Token::Space => pending_space = !line.spans.is_empty(),
            Token::Word(mut pieces) => {
                let mut word_w = spans_width(&pieces);
                let room = width.saturating_sub(line_w + usize::from(pending_space));
                if split_words
                    && word_w > width
                    && !line.spans.is_empty()
                    && let Some((start, rest)) = split_address(&pieces, room)
                {
                    if pending_space {
                        push_space(&mut line.spans, start.first());
                        pending_space = false;
                    }
                    append(&mut line.spans, start);
                    lines.push(std::mem::take(&mut line));
                    line.glue = Some("");
                    line_w = 0;
                    word_w = spans_width(&rest);
                    pieces = rest;
                }
                if !line.spans.is_empty() && line_w + word_w + usize::from(pending_space) > width {
                    lines.push(std::mem::take(&mut line));
                    line.glue = Some(if pending_space { " " } else { "" });
                    line_w = 0;
                    pending_space = false;
                }
                if pending_space {
                    push_space(&mut line.spans, pieces.first());
                    line_w += 1;
                    pending_space = false;
                }
                if split_words && word_w > width {
                    for (idx, chunk) in split_wide(&pieces, width).into_iter().enumerate() {
                        if idx > 0 {
                            lines.push(std::mem::take(&mut line));
                            line.glue = Some("");
                        }
                        line_w = spans_width(&chunk);
                        append(&mut line.spans, chunk);
                    }
                } else {
                    append(&mut line.spans, pieces);
                    line_w += word_w;
                }
            }
        }
    }

    if !line.spans.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// [`wrap`] for callers that only need the spans.
pub fn wrap_spans(spans: &[Span], width: usize) -> Vec<Vec<Span>> {
    wrap(spans, width, false)
        .into_iter()
        .map(|line| line.spans)
        .collect()
}

pub fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|span| display_width(&span.text)).sum()
}

/// A space takes the styling around it only when both neighbours share it;
/// otherwise a chip's background or a link's underline would bleed past the
/// last word.
fn push_space(line: &mut Vec<Span>, next: Option<&Span>) {
    match (line.last_mut(), next) {
        (Some(last), Some(next)) if same_style(last, next) => last.text.push(' '),
        (Some(last), _) => {
            let role = match last.role {
                Role::Heading(_) | Role::Quote => last.role,
                _ => Role::Body,
            };
            line.push(Span::new(" ", role, Mods::default()));
        }
        _ => {}
    }
}

/// Append word pieces, merging into the last span when the styling matches.
fn append(line: &mut Vec<Span>, pieces: Vec<Span>) {
    for piece in pieces {
        match line.last_mut() {
            Some(last) if same_style(last, &piece) => last.text.push_str(&piece.text),
            _ => line.push(piece),
        }
    }
}

fn same_style(a: &Span, b: &Span) -> bool {
    a.role == b.role && a.mods == b.mods && a.link == b.link
}

/// Break a line of spans into chunks at most `width` cells wide, after a space
/// when there is one near the end, or else after a slash if that is near the end
/// or keeps the name after it whole. Joined back together, the chunks are the
/// line again.
pub fn split_wide(spans: &[Span], width: usize) -> Vec<Vec<Span>> {
    let width = width.max(1);
    let cells: Vec<(char, usize, &Span)> = spans
        .iter()
        .flat_map(|span| {
            let cell = move |ch: char| (ch, ch.width().unwrap_or(0), span);
            span.text.chars().map(cell)
        })
        .collect();
    let mut out = Vec::new();
    let mut rest = cells.as_slice();
    loop {
        let mut used = 0;
        let mut end = 0;
        // Always take one, or a wide character in a narrow column never ends.
        while end < rest.len() && (end == 0 || used + rest[end].1 <= width) {
            used += rest[end].1;
            end += 1;
        }
        if end < rest.len() {
            let char_at = |at: usize| rest.get(at).map(|cell| cell.0);
            let is_slash = |at: usize| {
                let previous = at.checked_sub(2).and_then(char_at);
                splits_after(previous, rest[at - 1].0, char_at(at))
            };
            let is_near = |at: &usize| at * 3 >= end * 2;
            let fits = |at: &usize| {
                let is_over = |next: usize| rest[next].0 == ' ' || (next > *at && is_slash(next));
                let name = (*at..rest.len()).take_while(|next| !is_over(*next));
                let mut used = 0;
                name.map(|next| rest[next].1).all(|cells| {
                    used += cells;
                    used <= width
                })
            };
            let space = rest[..end].iter().rposition(|cell| cell.0 == ' ');
            let slash = || (1..=end).rev().find(|at| is_slash(*at));
            end = space
                .map(|at| at + 1)
                .filter(is_near)
                .or_else(|| slash().filter(|at| is_near(at) || fits(at)))
                .unwrap_or(end);
        }
        let (chunk, tail) = rest.split_at(end);
        let mut line = Vec::new();
        for (ch, _, span) in chunk {
            push_char(&mut line, *ch, span);
        }
        out.push(line);
        if tail.is_empty() {
            return out;
        }
        rest = tail;
    }
}

/// Whether an address can go on in the next line after `ch`.
fn splits_after(previous: Option<char>, ch: char, next: Option<char>) -> bool {
    ch == '/' && next.is_some_and(|next| next != '/') && previous != Some('/')
}

/// The widest part of a word that stays in one piece.
pub(super) fn widest_piece(word: &str) -> usize {
    let mut widest = 0;
    let mut start = 0;
    let mut previous = None;
    let mut chars = word.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        if next.is_none() || splits_after(previous, ch, next) {
            let end = at + ch.len_utf8();
            widest = widest.max(display_width(&word[start..end]));
            start = end;
        }
        previous = Some(ch);
    }
    widest
}

/// The part of an address that fits in `room`, up to one of its slashes, and
/// the rest. Not when only the `https://` would fit.
fn split_address(word: &[Span], room: usize) -> Option<(Vec<Span>, Vec<Span>)> {
    let chars: Vec<(char, &Span)> = word
        .iter()
        .flat_map(|span| span.text.chars().map(move |ch| (ch, span)))
        .collect();
    let mut used = 0;
    let mut at = None;
    for (idx, (ch, _)) in chars.iter().enumerate() {
        used += ch.width().unwrap_or(0);
        if used > room {
            break;
        }
        let next = chars.get(idx + 1).map(|next| next.0);
        let previous = idx.checked_sub(1).map(|idx| chars[idx].0);
        if splits_after(previous, *ch, next) {
            at = Some(idx + 1);
        }
    }
    let (start, rest) = chars.split_at(at?);
    let spans = |chars: &[(char, &Span)]| {
        let mut spans = Vec::new();
        for (ch, span) in chars {
            push_char(&mut spans, *ch, span);
        }
        spans
    };
    Some((spans(start), spans(rest)))
}

fn tokenize(spans: &[Span]) -> Vec<Token> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut word: Vec<Span> = Vec::new();

    for span in spans {
        for ch in span.text.chars() {
            if ch == '\n' {
                flush_word(&mut word, &mut tokens);
                tokens.push(Token::HardBreak);
            } else if ch.is_whitespace() {
                flush_word(&mut word, &mut tokens);
                if !matches!(tokens.last(), Some(Token::Space | Token::HardBreak)) {
                    tokens.push(Token::Space);
                }
            } else {
                push_char(&mut word, ch, span);
            }
        }
    }
    flush_word(&mut word, &mut tokens);
    tokens
}

fn flush_word(word: &mut Vec<Span>, tokens: &mut Vec<Token>) {
    if !word.is_empty() {
        tokens.push(Token::Word(std::mem::take(word)));
    }
}

/// Append `ch` to the current word, merging into the last piece when it shares
/// the incoming span's styling, otherwise starting a new styled piece.
fn push_char(word: &mut Vec<Span>, ch: char, span: &Span) {
    if word.last().is_some_and(|last| same_style(last, span)) {
        if let Some(last) = word.last_mut() {
            last.text.push(ch);
        }
    } else {
        let mut text = String::new();
        text.push(ch);
        word.push(Span {
            text,
            role: span.role,
            mods: span.mods,
            link: span.link,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::terminal::model::{Mods, Role};

    fn body(text: &str) -> Span {
        Span::body(text)
    }

    fn line_text(line: &[Span]) -> String {
        line.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn long_lines_break_after_a_space_when_one_is_near() {
        let chunks = |text: &str, width: usize| -> Vec<String> {
            split_wide(&[Span::new(text, Role::Body, Mods::default())], width)
                .iter()
                .map(|line| line.iter().map(|span| span.text.as_str()).collect())
                .collect()
        };
        assert_eq!(
            chunks("run --theme silk-dark", 16),
            ["run --theme ", "silk-dark"]
        );
        assert_eq!(chunks("a bcdefghijkl", 6), ["a bcde", "fghijk", "l"]);
        assert_eq!(
            chunks("https://example.com/install.sh", 24),
            ["https://example.com/", "install.sh"]
        );
        assert_eq!(
            chunks("src/dashboard/SomeVeryLongName.tsx", 24),
            ["src/dashboard/", "SomeVeryLongName.tsx"]
        );
        assert_eq!(
            chunks("/usr/local/share/something", 9),
            ["/usr/", "local/", "share/", "something"]
        );
        assert_eq!(
            chunks("a/muchtoolongforoneline", 9),
            ["a/muchtoo", "longforon", "eline"]
        );
        assert_eq!(chunks("\u{6f22}\u{5b57}", 1), ["\u{6f22}", "\u{5b57}"]);
        assert_eq!(chunks("", 5), [""]);
    }

    #[test]
    fn wraps_on_word_boundaries() {
        let spans = vec![body("the quick brown fox jumps")];
        let lines = wrap_spans(&spans, 10);
        for line in &lines {
            assert!(display_width(&line_text(line)) <= 10, "line too wide");
        }
        let joined: String = lines
            .iter()
            .map(|l| line_text(l))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(joined, "the quick brown fox jumps");
    }

    #[test]
    fn hard_break_forces_new_line() {
        let spans = vec![Span::new("alpha\nbeta", Role::Body, Mods::default())];
        let lines = wrap_spans(&spans, 80);
        assert_eq!(lines.len(), 2);
        assert_eq!(line_text(&lines[0]), "alpha");
        assert_eq!(line_text(&lines[1]), "beta");
    }

    #[test]
    fn spaces_do_not_inherit_a_neighbours_chip_or_underline() {
        let spans = vec![
            body("use "),
            Span::new("--theme", Role::InlineCode, Mods::default()),
            body(" to switch"),
        ];
        let line = &wrap(&spans, 80, false)[0].spans;
        let chip = line
            .iter()
            .find(|s| s.role == Role::InlineCode)
            .expect("chip");
        assert_eq!(chip.text, "--theme");
        assert_eq!(line_text(line), "use --theme to switch");
    }

    #[test]
    fn spaces_inside_one_style_stay_in_it() {
        let spans = vec![Span::new("two words", Role::Highlight, Mods::default())];
        let line = &wrap(&spans, 80, false)[0].spans;
        assert_eq!(line.len(), 1);
        assert_eq!(line[0].text, "two words");
    }

    #[test]
    fn glue_marks_wrapped_lines_but_not_hard_breaks() {
        let lines = wrap(&[body("aaa bbb\nccc")], 3, false);
        let glue: Vec<_> = lines.iter().map(|l| l.glue).collect();
        assert_eq!(glue, [None, Some(" "), None]);
        let split = wrap(&[body("abcdef")], 3, true);
        assert_eq!(split[1].glue, Some(""));
    }

    #[test]
    fn a_long_address_starts_where_the_text_before_it_ends() {
        let lines = |text: &str, width: usize| -> Vec<String> {
            let wrapped = wrap(&[body(text)], width, true);
            wrapped.iter().map(|line| line_text(&line.spans)).collect()
        };
        let command = "irm https://example.com/a/long/path/install.ps1 | iex";
        assert_eq!(
            lines(command, 30),
            ["irm https://example.com/a/", "long/path/install.ps1 | iex"]
        );
        // The `https://` alone isn't worth it.
        assert_eq!(
            lines("see https://example.com/install.ps1", 21),
            ["see", "https://example.com/", "install.ps1"]
        );
        let wrapped = wrap(&[body(command)], 30, true);
        assert_eq!(wrapped[1].glue, Some(""));
    }

    #[test]
    fn splits_long_words_only_when_asked() {
        let spans = vec![body("see abcdefghij")];
        assert!(
            wrap(&spans, 4, true)
                .iter()
                .all(|l| spans_width(&l.spans) <= 4)
        );
        assert_eq!(line_text(&wrap(&spans, 4, false)[1].spans), "abcdefghij");
    }

    #[test]
    fn truncate_respects_width() {
        assert_eq!(truncate("hello world", 8, "\u{2026}"), "hello w\u{2026}");
        assert_eq!(truncate("short", 10, "\u{2026}"), "short");
    }

    #[test]
    fn sanitize_strips_terminal_escapes() {
        // An OSC 52 clipboard-write smuggled into markdown text.
        let evil = "before\u{1b}]52;c;ZXZpbA==\u{7}after\u{1b}[31m";
        let clean = sanitize(evil);
        assert!(!clean.contains('\u{1b}'), "ESC must be stripped");
        assert!(!clean.contains('\u{7}'), "BEL must be stripped");
        assert!(clean.contains("before") && clean.contains("after"));
    }

    #[test]
    fn sanitize_keeps_clean_text_borrowed() {
        assert!(matches!(sanitize("plain\ttext"), Cow::Borrowed(_)));
    }
}
