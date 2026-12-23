//! Raw HTML that is nested too deeply to parse.
//!
//! The HTML parser takes quadratic time on nested elements, so a small file
//! with tens of thousands of them would keep it busy for minutes.

/// Elements open at once before a fragment is no longer worth parsing. Nobody
/// writes that by hand.
const MAX_OPEN: usize = 512;

const COMMENT: &str = "!--";

/// The tags and comments in `html` as `(start, end, name, closes)`.
fn tags(html: &str) -> impl Iterator<Item = (usize, usize, &str, bool)> {
    let mut from = 0;
    std::iter::from_fn(move || {
        loop {
            let start = from + html[from..].find('<')?;
            let rest = &html[start + 1..];
            if rest.starts_with("!--") {
                from = start + 1 + rest.find("-->").map_or(rest.len(), |end| end + 3);
                return Some((start, from, COMMENT, false));
            }
            let name = rest.trim_start_matches('/');
            let closes = name.len() + 1 == rest.len();
            if !(closes || name.len() == rest.len()) || !name.starts_with(is_letter) {
                from = start + 1;
                continue;
            }
            let end = start + 1 + tag_len(rest)?;
            from = end;
            let length = name
                .find(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '/' | '>'))
                .unwrap_or(name.len());
            return Some((start, end, &name[..length], closes));
        }
    })
}

fn is_letter(ch: char) -> bool {
    ch.is_ascii_alphabetic()
}

/// Length of a tag after its `<`. A `>` in a quoted value doesn't end it.
fn tag_len(rest: &str) -> Option<usize> {
    let mut quote = None;
    let mut value = false;
    for (at, ch) in rest.char_indices() {
        match (quote, ch) {
            (None, '>') => return Some(at + 1),
            (None, '"' | '\'') if value => quote = Some(ch),
            (Some(open), _) if open == ch => quote = None,
            _ => {}
        }
        value = ch == '=' || (value && ch.is_ascii_whitespace());
    }
    None
}

/// Comments, and elements that have no closing tag or commonly go without one.
fn closes_itself(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "a", "area", "br", "col", "dd", "dt", "embed", "hr", "img", "input", "li", "link", "meta",
        "option", "p", "source", "tbody", "td", "tfoot", "th", "thead", "tr", "track", "wbr",
    ];
    name == COMMENT || NAMES.iter().any(|known| name.eq_ignore_ascii_case(known))
}

/// Whether parsing `html` would take unreasonably long.
pub(crate) fn too_deep(html: &str) -> bool {
    let mut open: Vec<&str> = Vec::new();
    for (_, end, name, closes) in tags(html) {
        if closes {
            // A closing tag without its opening one closes nothing.
            let matching = open
                .iter()
                .rposition(|other| other.eq_ignore_ascii_case(name));
            if let Some(at) = matching {
                open.truncate(at);
            }
        } else if !html[..end].ends_with("/>") && !closes_itself(name) {
            open.push(name);
        }
        if open.len() > MAX_OPEN {
            return true;
        }
    }
    false
}

/// The text of `html` with every tag left out.
pub(crate) fn text(html: &str) -> String {
    // What is left can't form a new tag, so parsing it only decodes entities.
    let mut rest = String::with_capacity(html.len());
    let mut from = 0;
    for (start, end, _, _) in tags(html) {
        rest.push_str(&html[from..start].replace('<', "&lt;"));
        from = end;
    }
    rest.push_str(&html[from..].replace('<', "&lt;"));
    let fragment = scraper::Html::parse_fragment(&rest);
    let text = fragment.root_element().text().collect::<String>();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_elements_that_stay_open_count() {
        let over = MAX_OPEN + 1;
        assert!(too_deep(&"<div>".repeat(over)));
        assert!(too_deep(&"<ul><li>".repeat(over)));
        assert!(too_deep(&"<div></x>".repeat(over)));
        assert!(too_deep(&format!("<a \"b>{}", "<div>".repeat(over))));

        assert!(!too_deep(&"<div>x</div>".repeat(over)));
        assert!(!too_deep(&"<b/><br><p>x".repeat(over)));
        assert!(!too_deep(&"<td><b title='>'>x</b><tr>".repeat(over)));
        assert!(!too_deep(&"<!-- <div> --> 1 < 2".repeat(over)));
    }

    #[test]
    fn text_keeps_everything_but_the_tags() {
        assert_eq!(
            text("<p>a <b title='>'>b</b> &lt;c&gt; 1 < 2\n<!-- d -->e</p>"),
            "a b <c> 1 < 2 e"
        );
        assert_eq!(text("<<b>b>x"), "<b>x");
    }
}
