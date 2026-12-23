//! Keeps the syntax highlighter from running forever.
//!
//! Two grammars in the set have pairs of rules that hand the same position back
//! and forth, and the highlighter never leaves. In JavaScript it takes no more
//! than `x = 1 /* one */`. Typst highlights with the same grammars, so both
//! renderers need this. An invisible character at the right place breaks the
//! cycle.

use std::borrow::Cow;
use std::collections::HashMap;

/// JavaScript takes this for white space, so code copied from a PDF still runs.
pub const INVISIBLE: char = '\u{feff}';

const JAVASCRIPT: &[&str] = &[
    "cjs",
    "cts",
    "es6",
    "htc",
    "javascript",
    "javascript (rails)",
    "js",
    "js.erb",
    "jsx",
    "mjs",
    "mts",
    "qml",
    "qmlproject",
    "svelte",
    "svlt",
    "ts",
    "tsx",
    "typescript",
    "typescriptreact",
    "vue",
    "vue component",
];

const SCALA: &[&str] = &["sbt", "sc", "scala"];

/// Insert what it takes to highlight `code` safely. Borrowed when that's
/// nothing, which is nearly always.
pub fn defuse<'a>(lang: &str, code: &'a str) -> Cow<'a, str> {
    let lang = lang.to_ascii_lowercase();
    // Scripts turn up inside of pages, templates, and documentation comments.
    let mentions = |names: &[&str]| {
        code.split_whitespace().any(|word| {
            let word = word.to_ascii_lowercase();
            names.iter().any(|name| word.contains(name))
        })
    };
    let handles_events = || {
        code.split_whitespace().any(|word| {
            word.len() > 4 && word.is_char_boundary(2) && word[..2].eq_ignore_ascii_case("on")
        })
    };
    let is_plain = lang.is_empty();
    let javascript = !is_plain
        && code.contains("/*")
        && (JAVASCRIPT.contains(&lang.as_str()) || mentions(&["script", "js"]) || handles_events());
    let scala =
        !is_plain && code.contains('@') && (SCALA.contains(&lang.as_str()) || mentions(SCALA));
    if !javascript && !scala {
        return Cow::Borrowed(code);
    }

    let mut out = String::with_capacity(code.len() + 16);
    for line in code.split_inclusive('\n') {
        let comments = if javascript {
            trailing_comments(line)
        } else {
            Vec::new()
        };
        let mut comments = comments.into_iter().peekable();
        let mut previous = None;
        for (idx, ch) in line.char_indices() {
            let annotates = scala && previous == Some('@') && ch.is_ascii_punctuation();
            if comments.next_if_eq(&idx).is_some() || annotates {
                out.push(INVISIBLE);
            }
            out.push(ch);
            previous = Some(ch);
        }
    }
    Cow::Owned(out)
}

/// Every `/*` after a space from which only comments follow until the line
/// ends. The last one may go on in the next line. Whether it is a comment at
/// all, or part of a string, only the grammar knows.
fn trailing_comments(line: &str) -> Vec<usize> {
    let positions = |mark| {
        line.match_indices(mark)
            .map(|(at, _)| at)
            .collect::<Vec<_>>()
    };
    let ends = positions("*/");
    // From the right, so that what follows a comment has been judged already.
    let mut only_comments: HashMap<usize, bool> = HashMap::new();
    let mut after_end: HashMap<usize, bool> = HashMap::new();
    let mut found = Vec::new();
    for at in positions("/*").into_iter().rev() {
        let next_end = ends.partition_point(|end| *end < at + 2);
        let trails = ends.get(next_end).is_none_or(|end| {
            *after_end.entry(*end).or_insert_with(|| {
                let rest = line[end + 2..].trim_start();
                let next = line.len() - rest.len();
                rest.is_empty() || only_comments.get(&next).copied().unwrap_or(false)
            })
        });
        only_comments.insert(at, trails);
        if trails && line[..at].ends_with(char::is_whitespace) {
            found.push(at);
        }
    }
    found.reverse();
    found
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn only_comments_at_the_end_of_a_line_are_marked() {
        let marked = |code: &str| defuse("js", code).replace(INVISIBLE, "!");
        for (code, expected) in [
            ("x = 1 /* a */\n", "x = 1 !/* a */\n"),
            ("x = 1  /* a\nb */", "x = 1  !/* a\nb */"),
            ("f() /* a */ /* b\n", "f() !/* a */ !/* b\n"),
            ("f(/* a */ b) /* c */", "f(/* a */ b) !/* c */"),
            ("x /* a */ + 1", "x /* a */ + 1"),
            ("x/* a */\n", "x/* a */\n"),
            ("x = 1 // a\n", "x = 1 // a\n"),
        ] {
            assert_eq!(marked(code), expected, "{code}");
        }
    }

    #[test]
    fn other_languages_are_left_alone() {
        for (lang, code) in [
            ("c", "int x; /* a */\n"),
            ("java", "int x; /* a */\n"),
            ("bash", "ls /*\n"),
            ("", "x = 1 /* a */\n"),
        ] {
            assert!(matches!(defuse(lang, code), Cow::Borrowed(_)), "{lang}");
        }
        assert!(matches!(
            defuse("html", "<script>\nx = 1 /* a */\n</script>"),
            Cow::Owned(_)
        ));
    }
}
