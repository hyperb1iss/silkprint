//! Formats that are already text: code, data, logs, and prose.

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, WINDOWS_1252};

use super::markup::{Block, Inlines, Piece, Style, fence, to_markdown};

/// Lines longer than this mean a file relies on soft wrapping, the way prose
/// typed into a plain editor does.
const FIXED_LAYOUT_WIDTH: usize = 120;

/// Decode text of any common encoding, with line endings normalised.
///
/// A byte order mark wins, then valid UTF-8, then the encoding the document
/// `declared`. What is left is almost always Windows-1252.
pub fn decode(bytes: &[u8], declared: Option<&str>) -> String {
    let (encoding, bytes) = if let Some((encoding, bom)) = Encoding::for_bom(bytes) {
        (encoding, &bytes[bom..])
    } else if let Some(encoding) = unmarked_utf16(bytes) {
        (encoding, bytes)
    } else {
        // A cut in the middle of a character is no reason to doubt UTF-8.
        let valid = match std::str::from_utf8(bytes) {
            Ok(_) => true,
            Err(err) => err.error_len().is_none(),
        };
        let fallback = || declared.and_then(|label| Encoding::for_label(label.as_bytes()));
        if valid {
            (encoding_rs::UTF_8, bytes)
        } else {
            (fallback().unwrap_or(WINDOWS_1252), bytes)
        }
    };
    let (text, _) = encoding.decode_without_bom_handling(bytes);
    if text.contains('\r') {
        text.replace("\r\n", "\n")
    } else {
        text.into_owned()
    }
}

/// UTF-16 without a byte order mark: every other byte of Western text is zero.
fn unmarked_utf16(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = &bytes[..bytes.len().min(1024)];
    let (pairs, _) = head.as_chunks::<2>();
    let total = pairs.len();
    if total < 2 {
        return None;
    }
    let low = pairs.iter().filter(|[first, _]| *first == 0).count();
    let high = pairs.iter().filter(|[_, second]| *second == 0).count();
    if high * 10 > total * 8 && low * 10 < total {
        Some(UTF_16LE)
    } else if low * 10 > total * 8 && high * 10 < total {
        Some(UTF_16BE)
    } else {
        None
    }
}

/// Whether bytes are something other than text.
pub fn is_binary(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(16 * 1024)];
    if Encoding::for_bom(head).is_some() || unmarked_utf16(head).is_some() {
        return false;
    }
    // Escape, backspace, and form feed all turn up in logs and man pages.
    let control = |byte: &&u8| matches!(**byte, 0x01..=0x06 | 0x0e..=0x1a | 0x1c..=0x1f | 0x7f);
    head.contains(&0) || head.iter().filter(control).count() * 20 > head.len()
}

/// Reduce terminal output to the text it leaves on screen: escape sequences
/// go, a carriage return starts the line over, a backspace takes one back.
pub fn strip_ansi(text: &str) -> String {
    if !text.contains(['\u{1b}', '\u{9b}', '\r', '\u{8}', '\u{7}']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut line: Vec<char> = Vec::new();
    let mut column = 0_usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => skip_escape(&mut chars),
            '\u{9b}' => skip_control_sequence(&mut chars),
            '\r' => column = 0,
            '\u{8}' => column = column.saturating_sub(1),
            '\n' => {
                out.extend(line.drain(..));
                out.push('\n');
                column = 0;
            }
            _ if ch.is_control() && ch != '\t' => {}
            _ => {
                if let Some(cell) = line.get_mut(column) {
                    *cell = ch;
                } else {
                    line.push(ch);
                }
                column += 1;
            }
        }
    }
    out.extend(line);
    out
}

fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        Some('[') => skip_control_sequence(chars),
        // Titles and hyperlinks run until a bell or `ESC \`.
        Some(']' | 'P' | '_' | '^' | 'X') => {
            while let Some(ch) = chars.next() {
                if ch == '\u{7}' || (ch == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                    break;
                }
            }
        }
        Some('(' | ')' | '#') => {
            chars.next();
        }
        _ => {}
    }
}

fn skip_control_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(ch) = chars.next_if(|ch| !matches!(ch, '\n' | '\u{1b}')) {
        if matches!(ch, '\u{40}'..='\u{7e}') {
            break;
        }
    }
}

/// A whole file as one code block.
pub fn code(lang: &str, bytes: &[u8]) -> String {
    let text = decode(bytes, None);
    fence(lang, strip_ansi(&text).trim_end_matches('\n')) + "\n"
}

/// Values separated by commas, tabs, semicolons, or pipes. The `csv` fence
/// turns into a table wherever the document is rendered.
pub fn table(bytes: &[u8]) -> String {
    fence("csv", decode(bytes, None).trim_end_matches('\n')) + "\n"
}

/// JSON, spread over lines when it arrives without any.
pub fn json(bytes: &[u8]) -> String {
    let text = decode(bytes, None);
    let text = text.trim_end();
    let lines = text.lines().count().max(1);
    let minified = text.len() / lines > 160 || (lines == 1 && text.len() > 60);
    let pretty = (minified && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok())
        .then(|| indent_json(text));
    fence("json", pretty.as_deref().unwrap_or(text)) + "\n"
}

/// Re-indent valid JSON without touching a single value, so numbers keep the
/// digits they were written with and objects keep their order.
fn indent_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0_usize;
    let mut rest = text;
    let new_line = |out: &mut String, depth: usize| {
        out.push('\n');
        // Deeper than this, the code is off the page either way.
        out.push_str(&"  ".repeat(depth.min(40)));
    };
    while let Some(ch) = rest.chars().next() {
        let mut taken = ch.len_utf8();
        match ch {
            '"' => {
                taken = string_end(rest);
                out.push_str(&rest[..taken]);
            }
            '[' | '{' => {
                if let Some((inline, len)) = short_array(rest) {
                    out.push_str(&inline);
                    taken = len;
                } else {
                    out.push(ch);
                    depth += 1;
                    new_line(&mut out, depth);
                }
            }
            ']' | '}' => {
                depth = depth.saturating_sub(1);
                new_line(&mut out, depth);
                out.push(ch);
            }
            ',' => {
                out.push(ch);
                new_line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            _ if ch.is_whitespace() => {}
            _ => out.push(ch),
        }
        rest = &rest[taken..];
    }
    out
}

/// Length of the string literal `text` starts with, quotes included.
fn string_end(text: &str) -> usize {
    let mut escaped = false;
    for (idx, ch) in text.char_indices().skip(1) {
        match ch {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return idx + 1,
            _ => {}
        }
    }
    text.len()
}

/// An empty container, or an array of plain values short enough to read on
/// one line, with the length of source it covers.
fn short_array(text: &str) -> Option<(String, usize)> {
    const WIDTH: usize = 72;
    let mut out = String::new();
    let mut idx = 0;
    while let Some(ch) = text[idx..].chars().next() {
        match ch {
            '"' => {
                let end = string_end(&text[idx..]);
                out.push_str(&text[idx..idx + end]);
                idx += end;
                if out.len() > WIDTH {
                    return None;
                }
                continue;
            }
            '[' | '{' if idx > 0 => return None,
            ']' | '}' => {
                out.push(ch);
                return Some((out, idx + 1));
            }
            ':' => return None,
            ',' => out.push_str(", "),
            _ if ch.is_whitespace() => {}
            _ => out.push(ch),
        }
        idx += ch.len_utf8();
        if out.len() > WIDTH {
            return None;
        }
    }
    None
}

/// Plain text with its lines kept. Text laid out in columns stays monospaced;
/// text with a paragraph per line is set as prose.
pub fn plain(bytes: &[u8]) -> String {
    let text = strip_ansi(&decode(bytes, None));
    let longest = text.lines().map(|line| line.chars().count()).max();
    if longest.unwrap_or(0) <= FIXED_LAYOUT_WIDTH {
        return fence("", text.trim_end_matches('\n')) + "\n";
    }
    let mut blocks = Vec::new();
    let mut paragraph = Inlines::default();
    for line in text.lines() {
        if line.trim().is_empty() {
            blocks.push(Block::Paragraph(std::mem::take(&mut paragraph)));
            continue;
        }
        if !paragraph.0.is_empty() {
            paragraph.push(Piece::Break, Style::default(), None);
        }
        let words = line.trim_start();
        let indent = line[..line.len() - words.len()].replace('\t', "    ");
        let line = "\u{a0}".repeat(indent.chars().count()) + words;
        paragraph.push(Piece::Text(line), Style::default(), None);
    }
    blocks.push(Block::Paragraph(paragraph));
    to_markdown(&blocks)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn text_is_decoded_from_whatever_it_was_saved_as() {
        assert_eq!(decode("caf\u{e9}".as_bytes(), None), "café");
        assert_eq!(decode(b"\xef\xbb\xbfx", None), "x");
        assert_eq!(decode(b"\xff\xfeh\0i\0", None), "hi");
        assert_eq!(decode(b"h\0e\0l\0l\0o\0", None), "hello");
        assert_eq!(decode(b"caf\xe9 \x93q\x94", None), "café \u{201c}q\u{201d}");
        assert_eq!(decode(b"\x93\xfa\x96\x7b", Some("shift_jis")), "日本");
        assert_eq!(decode(b"a\r\nb\r\n", None), "a\nb\n");
        assert_eq!(decode(&"é".as_bytes()[..1], None), "\u{fffd}");
    }

    #[test]
    fn terminal_output_reads_as_it_looked() {
        assert_eq!(strip_ansi("\u{1b}[1;31merror\u{1b}[0m: bad"), "error: bad");
        assert_eq!(strip_ansi("10%\r50%\r100%\ndone"), "100%\ndone");
        assert_eq!(strip_ansi("N\u{8}NA\u{8}AM\u{8}ME\u{8}E"), "NAME");
        assert_eq!(
            strip_ansi("\u{1b}]8;;https://x\u{7}link\u{1b}]8;;\u{1b}\\ end"),
            "link end"
        );
        assert_eq!(strip_ansi("cut \u{1b}[3"), "cut ");
    }

    #[test]
    fn code_keeps_its_backticks_and_indentation() {
        assert_eq!(
            code("rust", b"  let a = 1;\n\n```\n"),
            "````rust\n  let a = 1;\n\n```\n````\n"
        );
        assert_eq!(code("", b""), "```\n\n```\n");
    }

    #[test]
    fn minified_json_is_spread_out_without_changing_values() {
        let source =
            r#"{"b":1.10,"a":[1,2,3],"s":"a\"],{","e":{},"n":[{"x":12345678901234567890}]}"#;

        assert_eq!(
            json(source.as_bytes()),
            "```json\n{\n  \"b\": 1.10,\n  \"a\": [1, 2, 3],\n  \"s\": \"a\\\"],{\",\n  \"e\": {},\n  \"n\": [\n    {\n      \"x\": 12345678901234567890\n    }\n  ]\n}\n```\n"
        );
    }

    #[test]
    fn json_that_is_readable_or_broken_is_left_alone() {
        let readable = "{\n    \"a\": 1\n}";
        let broken = format!("{{\"a\": {}", "x".repeat(100));

        assert_eq!(
            json(readable.as_bytes()),
            format!("```json\n{readable}\n```\n")
        );
        assert_eq!(json(broken.as_bytes()), format!("```json\n{broken}\n```\n"));
        let deep = "[".repeat(5000);
        assert_eq!(json(deep.as_bytes()), format!("```json\n{deep}\n```\n"));
    }

    #[test]
    fn plain_text_keeps_its_lines() {
        assert_eq!(
            plain(b"# not a heading\n  *x*\n"),
            "```\n# not a heading\n  *x*\n```\n"
        );

        let long = "word ".repeat(40);
        let prose = format!("{long}\n  - indented\n\n1. {long}");
        let out = plain(prose.as_bytes());
        let long = long.trim_end();
        assert_eq!(
            out,
            format!("{long}\\\n\u{a0}\u{a0}- indented\n\n1\\. {long}\n")
        );
    }

    #[test]
    fn control_characters_mark_binary_content() {
        assert!(is_binary(b"abc\0def"));
        assert!(is_binary(&[1, 2, 3, 4, 5, 65, 66]));
        assert!(!is_binary(b"plain \x1b[1mbold\x1b[0m"));
        assert!(!is_binary("日本語".as_bytes()));
        assert!(!is_binary(b""));
    }
}
