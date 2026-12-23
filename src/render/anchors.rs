//! What links to a place in the same document can say.
//!
//! Headings are reached by their text, the way GitHub does it, and anything
//! that HTML gives a name by that name. The reader, PDFs, and the link check
//! all go by what this module finds.

use std::collections::{HashMap, HashSet};

use comrak::nodes::{AstNode, NodeValue};

use super::html::tags;
use super::remote::percent_decode;
use super::semantics::{AnchorCounter, heading_slug};

/// What a link's fragment and the name of a place are compared by.
///
/// This forgives more than a browser. Generators of tables of contents don't
/// agree on case, dashes, and emoji, and what is meant is clear.
pub(crate) fn key(name: &str) -> String {
    let name = percent_decode(name);
    heading_slug(name.strip_prefix("user-content-").unwrap_or(&name))
}

/// Whether a fragment that names nothing leads to the top, as in a browser.
pub(crate) fn is_top(fragment: &str) -> bool {
    fragment.is_empty() || fragment.eq_ignore_ascii_case("top")
}

/// The keys of the places in each top-level block that has any.
pub(crate) fn by_block<'a>(root: &'a AstNode<'a>) -> Vec<(&'a AstNode<'a>, Vec<String>)> {
    let mut counter = AnchorCounter::default();
    let mut out = Vec::new();
    for block in root.children() {
        let mut keys = Vec::new();
        collect(block, &mut counter, &mut keys);
        keys.retain(|key| !key.is_empty());
        if !keys.is_empty() {
            out.push((block, keys));
        }
    }
    out
}

fn collect<'a>(block: &'a AstNode<'a>, counter: &mut AnchorCounter, out: &mut Vec<String>) {
    let mut html = String::new();
    for node in block.descendants() {
        match &node.data.borrow().value {
            // Notes are shown elsewhere.
            NodeValue::FootnoteDefinition(_) => return,
            NodeValue::Heading(_) => {
                let mut title = String::new();
                heading_text(node, &mut title);
                out.push(counter.next(&title));
            }
            NodeValue::HtmlBlock(block) => {
                let titles = tags::headings(&block.literal);
                out.extend(titles.iter().map(|title| counter.next(title)));
                html.push_str(&block.literal);
            }
            NodeValue::HtmlInline(tag) => html.push_str(tag),
            _ => {}
        }
    }
    out.extend(tags::places(&html).iter().map(|name| key(name)));
}

/// What a heading's anchor is made of. Pictures don't count.
fn heading_text<'a>(node: &'a AstNode<'a>, out: &mut String) {
    for child in node.children() {
        match &child.data.borrow().value {
            NodeValue::Text(text) => out.push_str(text),
            NodeValue::Code(code) => out.push_str(&code.literal),
            NodeValue::Math(math) => out.push_str(&math.literal),
            NodeValue::ShortCode(emoji) => out.push_str(&emoji.code),
            NodeValue::SoftBreak | NodeValue::LineBreak => out.push(' '),
            NodeValue::Image(_) => {}
            _ => heading_text(child, out),
        }
    }
}

/// Every address in the document's links and Markdown images.
pub(crate) fn link_targets<'a>(root: &'a AstNode<'a>) -> Vec<String> {
    let mut out = Vec::new();
    for node in root.descendants() {
        match &node.data.borrow().value {
            NodeValue::Link(link) | NodeValue::Image(link) => out.push(link.url.clone()),
            NodeValue::WikiLink(link) => out.push(super::semantics::wikilink_target(&link.url)),
            NodeValue::HtmlBlock(html) => out.extend(tags::addresses(&html.literal)),
            NodeValue::HtmlInline(html) => out.extend(tags::addresses(html)),
            _ => {}
        }
    }
    out
}

/// Typst labels for the places that links in the document lead to.
///
/// Typst rejects a link to a label that doesn't exist, and most places aren't
/// linked to, so only those that are get one.
#[derive(Debug, Default)]
pub struct Labels {
    /// By the position of the top-level block that carries it.
    blocks: HashMap<(usize, usize), String>,
    /// By the key of the place.
    targets: HashMap<String, String>,
}

impl Labels {
    pub(crate) fn collect<'a>(root: &'a AstNode<'a>) -> Self {
        let linked: HashSet<String> = link_targets(root)
            .iter()
            .filter_map(|url| url.strip_prefix('#').map(key))
            .collect();
        let mut labels = Self::default();
        if linked.is_empty() {
            return labels;
        }
        for (block, keys) in by_block(root) {
            let label = format!("silkprint-anchor-{}", labels.blocks.len());
            let mut is_used = false;
            for key in keys {
                if linked.contains(&key) && !labels.targets.contains_key(&key) {
                    labels.targets.insert(key, label.clone());
                    is_used = true;
                }
            }
            if is_used {
                labels.blocks.insert(position(block), label);
            }
        }
        labels
    }

    /// The label that a top-level block has to carry.
    pub(crate) fn of(&self, block: &AstNode<'_>) -> Option<&str> {
        self.blocks.get(&position(block)).map(String::as_str)
    }

    /// Where a link within the document leads, as Typst takes it.
    pub(crate) fn target(&self, url: &str) -> Option<String> {
        let fragment = url.strip_prefix('#')?;
        match self.targets.get(&key(fragment)) {
            Some(label) => Some(format!("<{label}>")),
            None => is_top(fragment).then(|| "(page: 1, x: 0pt, y: 0pt)".to_string()),
        }
    }
}

fn position(node: &AstNode<'_>) -> (usize, usize) {
    let start = node.data.borrow().sourcepos.start;
    (start.line, start.column)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(markdown: &str) -> Vec<String> {
        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, markdown);
        by_block(root)
            .into_iter()
            .flat_map(|(_, keys)| keys)
            .collect()
    }

    #[test]
    fn headings_are_named_like_on_github() {
        for (heading, fragment) in [
            ("## The `foo` option", "the-foo-option"),
            ("## A & B", "a--b"),
            ("## \u{1f3a8} Themes", "-themes"),
            ("## :art: Themes", "art-themes"),
            ("## snake_case", "snake_case"),
            ("## Caf\u{e9}", "caf%C3%A9"),
            ("## What's *new*?", "whats-new"),
            ("## ![logo](x.png) Name", "-name"),
            ("## Plain", "user-content-plain"),
            ("<h2 align=\"center\">In <b>HTML</b></h2>", "in-html"),
            ("> ## Quoted", "Quoted"),
            ("- ## Listed", "listed"),
            ("<a name=\"Page_5\"></a>", "Page_5"),
        ] {
            assert_eq!(keys(heading), [key(fragment)], "{heading}");
        }
    }

    #[test]
    fn repeated_headings_count_wherever_they_are() {
        let markdown = "# A\n\n> # A\n\n<h1>A</h1>\n\n[^1]: # A\n\n# A\n\nx[^1]\n";
        assert_eq!(keys(markdown), ["a", "a-1", "a-2", "a-3"]);
        assert_eq!(keys("# \u{1f3a8}\n\n<b id=\"-\">x</b>\n"), [""; 0]);
    }

    #[test]
    fn links_are_found_in_html_too() {
        let arena = comrak::Arena::new();
        let source = "[a](#a) [[b.md]]\n\n<p><a href=\"#c\">x</a>\n<a href='x?y&amp;z'>x</a></p>\n\n\
                      a <a class=x href=d>x</a> <img src=\"no\"> <https://e.com> ![](e.png)\n";
        let root = crate::render::markdown::parse(&arena, source);
        assert_eq!(
            link_targets(root),
            ["#a", "b.md", "#c", "x?y&z", "d", "https://e.com", "e.png"]
        );
    }
}
