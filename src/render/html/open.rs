//! HTML elements that open in one block and close in another.
//!
//! `<div align="center">` usually has ordinary Markdown between its tags. The
//! Markdown parser takes the tags for unrelated blocks, so whoever needs to
//! know what is inside pairs them up again.

use std::ops::Range;

use scraper::Html;
use scraper::node::Element;

use super::tags::tags;

/// Elements open at once within one HTML block.
const MAX_OPEN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Name {
    Details,
    Div,
    Center,
    /// Runs on across HTML, but the next Markdown block ends it, as in HTML.
    Paragraph,
}

impl Name {
    fn of(tag: &str) -> Option<Self> {
        match tag {
            "details" => Some(Self::Details),
            "div" => Some(Self::Div),
            "center" => Some(Self::Center),
            "p" => Some(Self::Paragraph),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Tag {
    pub name: Name,
    pub close: bool,
    pub at: Range<usize>,
}

/// What is centered among blocks that follow each other.
#[derive(Debug, Default)]
pub(crate) struct Centering {
    open: Vec<(Name, bool)>,
}

impl Centering {
    /// Whether the next block of Markdown is centered.
    pub(crate) fn of_markdown(&mut self) -> bool {
        while matches!(self.open.last(), Some((Name::Paragraph, _))) {
            self.open.pop();
        }
        self.is_on()
    }

    /// The parts of an HTML block, and whether what is around each of them
    /// centers it.
    pub(crate) fn of_html<'a>(&mut self, html: &'a str) -> Vec<(&'a str, bool)> {
        let tags = unmatched(html);
        let end_of = |index: usize| tags.get(index).map_or(html.len(), |tag| tag.at.start);
        let mut parts = vec![(&html[..end_of(0)], self.is_on())];
        for (index, tag) in tags.iter().enumerate() {
            let start = if tag.close { tag.at.end } else { tag.at.start };
            if tag.close {
                self.close(tag.name);
            }
            parts.push((&html[start..end_of(index + 1)], self.is_on()));
            if !tag.close && self.open.len() < MAX_OPEN {
                let centers = opens_centered(&html[tag.at.clone()]);
                self.open.push((tag.name, centers));
            }
        }
        parts
    }

    /// Close what ends within a block of Markdown, as in `text</div>`.
    pub(crate) fn close_from_within(&mut self, html: &str) {
        for tag in unmatched(html).iter().filter(|tag| tag.close) {
            self.close(tag.name);
        }
    }

    pub(crate) fn is_on(&self) -> bool {
        self.open.iter().any(|(_, centers)| *centers)
    }

    fn close(&mut self, name: Name) {
        if let Some(at) = self.open.iter().rposition(|(open, _)| *open == name) {
            self.open.truncate(at);
        }
    }
}

/// Container tags in `html` whose other half is somewhere else.
pub(crate) fn unmatched(html: &str) -> Vec<Tag> {
    let mut opened: Vec<(String, Range<usize>)> = Vec::new();
    let mut closed: Vec<Tag> = Vec::new();
    for (start, end, name, close) in tags(html) {
        let (at, name) = (start..end, name.to_ascii_lowercase());
        if !close {
            if is_void(&name) {
                continue;
            }
            // HTML lets these go without a closing tag.
            while opened.last().is_some_and(|(last, _)| ends(&name, last)) {
                opened.pop();
            }
            if opened.len() < MAX_OPEN {
                opened.push((name, at));
            }
        } else if let Some(idx) = opened.iter().rposition(|(open, _)| *open == name) {
            // Whatever sits between the two belongs to them.
            let start = opened[idx].1.start;
            opened.truncate(idx);
            while closed.last().is_some_and(|tag| tag.at.start > start) {
                closed.pop();
            }
        } else if let Some(name) = Name::of(&name) {
            closed.push(Tag { name, close, at });
        }
    }
    let mut tags = closed;
    tags.extend(opened.into_iter().filter_map(|(name, at)| {
        let name = Name::of(&name)?;
        let close = false;
        Some(Tag { name, close, at })
    }));
    tags.sort_by_key(|tag| tag.at.start);
    tags
}

/// Whether an element ends the one it would otherwise be inside of, which may
/// have no closing tag of its own.
fn ends(next: &str, last: &str) -> bool {
    match next {
        "p" => last == "p",
        "li" => matches!(last, "li" | "p"),
        "dd" | "dt" => matches!(last, "dd" | "dt" | "p"),
        "td" | "th" => matches!(last, "td" | "th" | "p"),
        "tr" => matches!(last, "tr" | "td" | "th" | "p"),
        _ => false,
    }
}

/// Elements that never have content.
fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Whether an opening tag on its own asks for centering.
pub(crate) fn opens_centered(tag: &str) -> bool {
    Html::parse_fragment(tag)
        .tree
        .nodes()
        .filter_map(|node| node.value().as_element())
        .any(|el| el.name() == "center" || is_centered(el))
}

/// Whether an element asks for centering, with `align` or in its style.
pub(crate) fn is_centered(el: &Element) -> bool {
    if el
        .attr("align")
        .is_some_and(|a| a.eq_ignore_ascii_case("center"))
    {
        return true;
    }
    el.attr("style").is_some_and(|style| {
        style.split(';').any(|decl| {
            let mut parts = decl.splitn(2, ':');
            matches!(
                (parts.next(), parts.next()),
                (Some(prop), Some(val))
                    if prop.trim().eq_ignore_ascii_case("text-align")
                        && val.trim().eq_ignore_ascii_case("center")
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centering_lasts_until_its_closing_tag() {
        let mut state = Centering::default();
        assert!(!state.of_markdown());
        assert_eq!(
            state.of_html("<p>a</p><div align=center><b>x</b>"),
            [("<p>a</p>", false), ("<div align=center><b>x</b>", false)]
        );
        assert!(state.of_markdown());
        assert_eq!(state.of_html("<img src=a>"), [("<img src=a>", true)]);
        // A paragraph ends with the next block, whatever the source says.
        assert_eq!(state.of_html("<p>").len(), 2);
        assert!(state.of_markdown());
        assert_eq!(state.of_html("b</div>c"), [("b", true), ("c", false)]);
        assert!(!state.of_markdown());

        state.of_html("<center>");
        assert!(state.is_on());
        state.close_from_within("<b></b></center>");
        assert!(!state.is_on());
    }
}
