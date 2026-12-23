use std::fmt::Write;

/// Escape text so that Typst sets it as written.
///
/// Characters that mean something anywhere in markup get a backslash. Block
/// markers (`-`, `+`, `=`, `/`, `1.`) only matter at the start of a line, so
/// they are escaped there. Text can follow other text with nothing in between,
/// so the start of `s` counts as the start of a line.
pub(crate) fn escape_typst_content(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    let mut line_start = true;
    let mut in_number = false;
    let mut chars = s.char_indices().peekable();
    while let Some((idx, c)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        let ends_marker = next.is_none_or(char::is_whitespace);
        let special = match c {
            '#' | '*' | '_' | '@' | '<' | '>' | '$' | '\\' | '~' | '[' | ']' | '`' => true,
            '/' => idx == 0 || (line_start && ends_marker) || matches!(next, Some('/' | '*')),
            '-' => idx == 0 || (line_start && ends_marker) || next == Some('?'),
            '+' => idx == 0 || (line_start && ends_marker),
            '=' => line_start,
            '.' => (idx == 0 || in_number) && ends_marker,
            // Typst ends a line at these, Markdown and HTML don't.
            '\u{B}' | '\u{C}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
                continue;
            }
            _ => false,
        };
        in_number = c.is_ascii_digit() && (line_start || in_number);
        line_start = matches!(c, '\n' | '\r') || (line_start && c.is_whitespace());
        if special {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The destination of a Typst link, as a string literal.
///
/// Typst gives up on the whole document over a link it won't take.
pub(crate) fn typst_link_target(url: &str) -> Result<String, &'static str> {
    const MAX_BYTES: usize = 8000;
    if url.is_empty() {
        Err("the address is empty")
    } else if url.len() > MAX_BYTES {
        Err("the address is too long")
    } else {
        Ok(format!("\"{}\"", escape_typst_string(url)))
    }
}

/// Escape special characters in Typst string literals (inside `"`).
pub(crate) fn escape_typst_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Emit inline code.
///
/// Typst reads two backticks as empty raw text and three as a block with a
/// language tag, so only a single pair is safe, and only around text without
/// backticks of its own.
pub(crate) fn typst_inline_code(literal: &str) -> String {
    if literal.is_empty() || literal.contains('`') {
        format!("#raw(\"{}\");", escape_typst_string(literal))
    } else {
        format!("`{literal}`")
    }
}

#[cfg(test)]
mod tests {
    use typst::syntax::{SyntaxKind, SyntaxNode};

    use super::*;

    /// What Typst would print for markup made of nothing but text.
    fn printed(node: &SyntaxNode, out: &mut String) -> Result<(), SyntaxKind> {
        match node.kind() {
            SyntaxKind::Markup => {
                return node.children().try_for_each(|child| printed(child, out));
            }
            SyntaxKind::Escape => match node.leaf_text().strip_prefix("\\u{") {
                Some(hex) => out.extend(
                    u32::from_str_radix(hex.trim_end_matches('}'), 16)
                        .ok()
                        .and_then(char::from_u32),
                ),
                None => out.push_str(&node.leaf_text()[1..]),
            },
            // An optional hyphen, which prints as nothing.
            SyntaxKind::Shorthand if node.leaf_text() == "-?" => return Err(node.kind()),
            SyntaxKind::Text
            | SyntaxKind::Space
            | SyntaxKind::Parbreak
            | SyntaxKind::SmartQuote
            | SyntaxKind::Shorthand => out.push_str(node.leaf_text()),
            other => return Err(other),
        }
        Ok(())
    }

    #[test]
    fn escaped_text_reads_back_as_the_same_text() {
        const ALPHABET: &[char] = &[
            'a', '1', ' ', '\n', '\u{2028}', '.', '-', '+', '=', '/', '*', '_', '#', '$', '@', '<',
            '>', '[', ']', '(', ')', '{', '}', '`', '~', '\\', '?', ':', ';', '"', '\'', '&', '!',
        ];
        let check = |text: &str| {
            let markup = escape_typst_content(text);
            let mut out = String::new();
            let result = printed(&typst::syntax::parse(&markup), &mut out);
            assert_eq!(result, Ok(()), "{text:?} became {markup:?}");
            assert_eq!(out, text, "{markup:?}");
        };
        for a in ALPHABET {
            for b in ALPHABET {
                for c in ALPHABET {
                    check(&format!("{a}{b}{c}"));
                    check(&format!("a\n{a}{b}{c}"));
                }
            }
        }
        check("see https://example.com and mailto:a@b.c");
        check("a\n  12. twelve");
    }

    #[test]
    fn links_typst_rejects_are_caught_first() {
        assert_eq!(typst_link_target("a\"b"), Ok("\"a\\\"b\"".to_string()));
        assert!(typst_link_target("").is_err());
        assert!(typst_link_target(&"x".repeat(8000)).is_ok());
        assert!(typst_link_target(&"x".repeat(8001)).is_err());
    }

    #[test]
    fn escape_content_special_chars() {
        let result = escape_typst_content("# Hello *world* _foo_");
        assert_eq!(result, "\\# Hello \\*world\\* \\_foo\\_");
    }

    #[test]
    fn escape_content_brackets() {
        let result = escape_typst_content("array[0] and [link]");
        assert_eq!(result, "array\\[0\\] and \\[link\\]");
    }

    #[test]
    fn escape_content_no_special_chars() {
        let result = escape_typst_content("plain text");
        assert_eq!(result, "plain text");
    }

    #[test]
    fn escape_content_keeps_comment_openers_visible() {
        assert_eq!(escape_typst_content("a // b /* c"), "a \\// b \\/\\* c");
        assert_eq!(escape_typst_content("and/or"), "and/or");
    }

    #[test]
    fn escape_content_backticks_do_not_open_raw_text() {
        assert_eq!(escape_typst_content("a ` tick"), "a \\` tick");
    }

    #[test]
    fn escape_content_leading_block_markers_stay_text() {
        assert_eq!(escape_typst_content("- item"), "\\- item");
        assert_eq!(escape_typst_content("= title"), "\\= title");
        assert_eq!(escape_typst_content("12. twelve"), "12\\. twelve");
        assert_eq!(escape_typst_content("3.14 - 1 = 2.14"), "3.14 - 1 = 2.14");
    }

    #[test]
    fn escape_string_quotes_and_backslashes() {
        let result = escape_typst_string(r#"path\to\"file""#);
        assert!(result.contains("\\\\"));
        assert!(result.contains("\\\""));
    }

    #[test]
    fn inline_code_cannot_close_itself() {
        assert_eq!(typst_inline_code("plain"), "`plain`");
        assert_eq!(typst_inline_code("a`b"), "#raw(\"a`b\");");
        assert_eq!(
            typst_inline_code("`#x(\"y\")`"),
            "#raw(\"`#x(\\\"y\\\")`\");"
        );
        assert_eq!(typst_inline_code(""), "#raw(\"\");");
    }
}
