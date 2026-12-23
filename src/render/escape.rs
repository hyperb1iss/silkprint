/// Escape special Typst markup characters in content text.
///
/// Characters that have special meaning anywhere in Typst body content are
/// prefixed with a backslash. Block markers (`-`, `+`, `=`, `/`, `1.`) only
/// matter at the start of a line, so they are escaped only when they lead the
/// text, and a slash only when it would open a comment.
pub(crate) fn escape_typst_content(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    let enum_dot = enum_marker_dot(s);
    let mut chars = s.char_indices().peekable();
    while let Some((idx, c)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        let special = match c {
            '#' | '*' | '_' | '@' | '<' | '>' | '$' | '\\' | '~' | '[' | ']' | '`' => true,
            '/' => idx == 0 || matches!(next, Some('/' | '*')),
            '-' | '+' | '=' => idx == 0,
            '.' => enum_dot == Some(idx),
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Byte offset of the dot when `s` opens like a numbered list item (`12. `).
fn enum_marker_dot(s: &str) -> Option<usize> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let rest = s.get(digits..)?.strip_prefix('.')?;
    (digits > 0 && (rest.is_empty() || rest.starts_with(char::is_whitespace))).then_some(digits)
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
    use super::*;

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
