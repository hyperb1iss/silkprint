//! Prepares XML for the two parsers that read it.

use std::borrow::Cow;

/// Elements nested deeper than this are an attack, not a document. The XML
/// parser recurses, so it would run out of stack.
const MAX_NESTING: usize = 400;

/// The encoding an XML declaration names.
pub fn encoding(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]);
    let declaration = head.split("?>").next()?;
    let (_, rest) = declaration.split_once("encoding")?;
    let name = rest.trim_start().strip_prefix('=')?.trim_start();
    let quote = name.chars().next().filter(|ch| matches!(ch, '"' | '\''))?;
    name.split(quote).nth(1).map(str::to_string)
}

/// Whether elements nest deeper than any parser should be asked to follow.
pub fn too_deep(source: &str) -> bool {
    let mut depth = 0_usize;
    let mut rest = source;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        let len = markup_len(rest);
        let tag = &rest[..len];
        rest = &rest[len..];
        if tag.starts_with("</") {
            depth = depth.saturating_sub(1);
        } else if !tag.ends_with("/>") && !tag.starts_with("<!") && !tag.starts_with("<?") {
            depth += 1;
            if depth > MAX_NESTING {
                return true;
            }
        }
    }
    false
}

/// Spell out `<a id="x"/>` as `<a id="x"></a>`.
///
/// An HTML parser ignores the slash, and would put the rest of the chapter
/// inside the element.
pub fn expand_empty_tags(source: &str) -> Cow<'_, str> {
    const VOID: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];
    if !source.contains("/>") {
        return Cow::Borrowed(source);
    }
    let mut out = String::with_capacity(source.len() + source.len() / 16);
    let mut rest = source;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let len = markup_len(rest);
        let tag = &rest[..len];
        rest = &rest[len..];
        let name = tag[1..]
            .split(|ch: char| ch.is_whitespace() || matches!(ch, '/' | '>'))
            .next()
            .unwrap_or_default();
        let is_element = name.starts_with(char::is_alphabetic);
        match tag.strip_suffix("/>") {
            Some(open) if is_element && !VOID.contains(&name.to_ascii_lowercase().as_str()) => {
                out.push_str(open);
                out.push_str("></");
                out.push_str(name);
                out.push('>');
            }
            _ => out.push_str(tag),
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Length of the tag, comment, or section that `text` starts with.
fn markup_len(text: &str) -> usize {
    for (open, close) in [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")] {
        if text.starts_with(open) {
            return text.find(close).map_or(text.len(), |end| end + close.len());
        }
    }
    let mut quote = None;
    for (idx, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (Some(open), _) => {
                if open == byte {
                    quote = None;
                }
            }
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return idx + 1,
            _ => {}
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn empty_tags_are_spelled_out() {
        assert_eq!(
            expand_empty_tags("<a id='x/>'/>b<br/><!-- <i/> --><x:y a=\"1\" />c<"),
            "<a id='x/>'></a>b<br/><!-- <i/> --><x:y a=\"1\" ></x:y>c<"
        );
    }

    #[test]
    fn only_real_nesting_counts() {
        assert!(!too_deep(&"<a/>".repeat(9000)));
        assert!(!too_deep(&"<a x='>'></a>".repeat(9000)));
        assert!(!too_deep(&format!("<!--{}-->", "<a>".repeat(9000))));
        assert!(too_deep(&"<a>".repeat(9000)));
    }

    #[test]
    fn declared_encodings_are_found() {
        let name = |xml: &str| encoding(xml.as_bytes());
        assert_eq!(
            name("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a/>").as_deref(),
            Some("ISO-8859-1")
        );
        assert_eq!(name("<?xml version='1.0'?><a encoding='x'/>"), None);
        assert_eq!(name("<?xml encoding"), None);
        assert_eq!(name("<?xml encoding=\u{fffd}UTF-8?>"), None);
        assert_eq!(name("<?xml encoding=\"UTF-8"), Some("UTF-8".to_string()));
    }
}
