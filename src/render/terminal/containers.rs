//! HTML elements that wrap Markdown.
//!
//! `<details>` and `<div align="center">` usually open in one HTML block and
//! close in another, with ordinary Markdown in between. The parser sees those
//! as unrelated siblings, so [`Containers`] pairs them up again as it goes.

use std::ops::Range;

use super::html::{is_void, opens_centered, tags};
use super::model::{Block, Span};

/// Containers open at once. Real documents nest a few deep; anything past this
/// is treated as if its tag weren't there.
const MAX_DEPTH: usize = 32;

/// Elements open at once within one HTML block.
const MAX_OPEN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Name {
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
struct Tag {
    name: Name,
    close: bool,
    at: Range<usize>,
}

enum Open {
    Align {
        name: Name,
        centered: bool,
    },
    Details {
        line: usize,
        summary: Vec<Span>,
        body: Vec<Block>,
        open: bool,
    },
}

impl Open {
    fn name(&self) -> Name {
        match self {
            Self::Align { name, .. } => *name,
            Self::Details { .. } => Name::Details,
        }
    }
}

/// Collects sibling blocks, putting each one inside whatever is open.
#[derive(Default)]
pub(super) struct Containers {
    open: Vec<Open>,
    done: Vec<(usize, Block)>,
}

impl Containers {
    /// Add Markdown blocks that start on source line `line`.
    pub(super) fn markdown(&mut self, line: usize, blocks: Vec<Block>) {
        while matches!(self.open.last(), Some(open) if open.name() == Name::Paragraph) {
            self.pop();
        }
        self.extend(line, blocks);
    }

    pub(super) fn is_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// Whether what comes next goes inside a `<details>`.
    pub(super) fn in_fold(&self) -> bool {
        self.open
            .iter()
            .any(|open| matches!(open, Open::Details { .. }))
    }

    /// Close what `html` says has ended. It comes from inside the block added
    /// last, such as `text</details>`.
    pub(super) fn close_from_within(&mut self, html: &str) {
        for tag in unmatched(html).iter().filter(|tag| tag.close) {
            self.close(tag.name);
        }
    }

    /// Add an HTML block, opening and closing containers as its tags say.
    /// `parse` turns a fragment into blocks and closes what it leaves open.
    pub(super) fn html(
        &mut self,
        line: usize,
        html: &str,
        mut parse: impl FnMut(&str) -> Vec<Block>,
    ) {
        let tags = unmatched(html);
        let end_of = |idx: usize| tags.get(idx).map_or(html.len(), |tag| tag.at.start);
        self.extend(line, parse(&html[..end_of(0)]));
        for (idx, tag) in tags.iter().enumerate() {
            let end = end_of(idx + 1);
            if tag.close {
                self.close(tag.name);
                self.extend(line, parse(&html[tag.at.end..end]));
                continue;
            }
            let mut blocks = parse(&html[tag.at.start..end]);
            if self.open.len() >= MAX_DEPTH {
                self.extend(line, blocks);
                continue;
            }
            if tag.name == Name::Details
                && let Some(Block::Details {
                    summary,
                    body,
                    open,
                }) = blocks.pop()
            {
                self.open.push(Open::Details {
                    line,
                    summary,
                    body,
                    open,
                });
            } else {
                self.extend(line, blocks);
                self.open.push(Open::Align {
                    name: tag.name,
                    centered: opens_centered(&html[tag.at.clone()]),
                });
            }
        }
    }

    /// Everything collected, each with its source line. Containers nobody
    /// closed end here.
    pub(super) fn finish(mut self) -> Vec<(usize, Block)> {
        while !self.open.is_empty() {
            self.pop();
        }
        self.done
    }

    fn extend(&mut self, line: usize, blocks: Vec<Block>) {
        if blocks.is_empty() {
            return;
        }
        let centered = self
            .open
            .iter()
            .any(|open| matches!(open, Open::Align { centered: true, .. }));
        for block in blocks {
            let block = if centered { block.centered() } else { block };
            self.place(line, block);
        }
    }

    fn place(&mut self, line: usize, block: Block) {
        let inside = self.open.iter_mut().rev().find_map(|open| match open {
            Open::Details { body, .. } => Some(body),
            Open::Align { .. } => None,
        });
        match inside {
            Some(body) => body.push(block),
            None => self.done.push((line, block)),
        }
    }

    fn close(&mut self, name: Name) {
        if let Some(at) = self.open.iter().rposition(|open| open.name() == name) {
            while self.open.len() > at {
                self.pop();
            }
        }
    }

    fn pop(&mut self) {
        if let Some(Open::Details {
            line,
            summary,
            body,
            open,
        }) = self.open.pop()
        {
            self.place(
                line,
                Block::Details {
                    summary,
                    body,
                    open,
                },
            );
        }
    }
}

/// Container tags in `html` whose other half is somewhere else.
fn unmatched(html: &str) -> Vec<Tag> {
    let mut opened: Vec<(String, Range<usize>)> = Vec::new();
    let mut closed: Vec<Tag> = Vec::new();
    for (at, name, close) in tags(html) {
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

#[cfg(test)]
mod tests {
    use comrak::Arena;

    use super::super::model::RenderedDoc;
    use super::super::walk::{spans_to_text, walk};
    use crate::warnings::WarningCollector;

    /// The block tree in brief: `d(...)` is a fold, `c(...)` is centered.
    fn shape(source: &str) -> String {
        fn brief(blocks: &[super::Block]) -> String {
            use super::Block;
            let each: Vec<String> = blocks
                .iter()
                .map(|block| match block {
                    Block::Details {
                        summary,
                        body,
                        open,
                    } => {
                        let mark = if *open { "+" } else { "" };
                        format!("d{mark}({}: {})", spans_to_text(summary), brief(body))
                    }
                    Block::Center(inner) => format!("c({})", brief(inner)),
                    Block::Paragraph(spans) => spans_to_text(spans),
                    Block::Heading { spans, .. } => format!("#{}", spans_to_text(spans)),
                    Block::Image { alt, .. } => format!("!{}", alt.text),
                    Block::List(list) => {
                        let items: Vec<String> =
                            list.items.iter().map(|item| brief(&item.blocks)).collect();
                        format!("[{}]", items.join(" | "))
                    }
                    other => format!("{other:?}"),
                })
                .collect();
            each.join(", ")
        }
        brief(&doc(source).blocks)
    }

    fn doc(source: &str) -> RenderedDoc {
        let arena = Arena::new();
        let root = crate::render::markdown::parse(&arena, source);
        walk(root, &mut WarningCollector::new())
    }

    #[test]
    fn a_fold_holds_the_markdown_up_to_its_closing_tag() {
        assert_eq!(
            shape("<details>\n<summary>More</summary>\n\nin\n\n## H\n\n</details>\n\nout"),
            "d(More: in, #H), out"
        );
        assert_eq!(
            shape(
                "<details open><summary>A</summary>\n\none\n\n<details><summary>B</summary>\n\ntwo\n\n</details>\n\nthree\n\n</details>"
            ),
            "d+(A: one, d(B: two), three)"
        );
        assert_eq!(
            shape(
                "<details><summary>A</summary>\n\none\n\n</details>\n<details><summary>B</summary>\n\ntwo\n\n</details>"
            ),
            "d(A: one), d(B: two)"
        );
        assert_eq!(
            shape("- item\n\n  <details><summary>S</summary>\n\n  in\n\n  </details>\n- next"),
            "[item, d(S: in) | next]"
        );
    }

    #[test]
    fn a_closing_tag_counts_wherever_it_is() {
        let fold = "<details><summary>S</summary>\n\n";
        for (inside, shown) in [
            ("in</details>", "in"),
            ("in **bold**</details>", "in bold"),
            ("- a\n- b\n  </details>", "[a | b]"),
            ("- a\n  - b\n\n    </details>", "[a, [b]]"),
            ("## in </details>", "#in "),
        ] {
            assert_eq!(
                shape(&format!("{fold}{inside}\n\n# Rest")),
                format!("d(S: {shown}), #Rest"),
                "{inside}"
            );
        }
        let quoted = shape(&format!("{fold}> in\n>\n> </details>\n\n# Rest"));
        assert!(quoted.ends_with("), #Rest"), "{quoted}");
        let centered = "<div align=\"center\">\n\n";
        assert_eq!(
            shape(&format!("{centered}**in**</div>\n\nout")),
            "c(in), out"
        );
        assert_eq!(
            shape(&format!("{centered}<a href=\"x.md\">in</a></div>\n\nout")),
            "c(in), out"
        );
        // Not the ones that close something of their own, or are code.
        for inside in [
            "- a\n\n  <details><summary>T</summary>\n\n  b\n\n  </details>",
            "`</details>`",
        ] {
            assert!(
                shape(&format!("{fold}{inside}\n\nmore\n\n</details>\n\nout"))
                    .ends_with(", more), out"),
                "{inside}"
            );
        }
    }

    #[test]
    fn a_centered_div_centers_the_markdown_inside() {
        assert_eq!(
            shape(
                "<div align=\"center\">\n\n# T\n\ntext\n\n<div>\n\nmore\n\n</div>\n\n![pic](a.png)\n\n</div>\n\nleft"
            ),
            "c(#T), c(text), c(more), c(!pic), left"
        );
        assert_eq!(
            shape(
                "<p align=\"center\">\n<img src=\"a.png\" alt=\"a\">\n\n<img src=\"b.png\" alt=\"b\">\n\nleft"
            ),
            "c(!a), c(!b), left"
        );
    }

    #[test]
    fn stray_and_missing_tags_do_no_harm() {
        assert_eq!(shape("</details>\n\na\n\n</div>\n\nb"), "a, b");
        assert_eq!(shape("<details><summary>S</summary>\n\na"), "d(S: a)");
        assert_eq!(
            shape("<div align=\"center\">\n\n<details><summary>S</summary>\n\na\n\n</div>\n\nb"),
            "d(S: c(a)), b"
        );
        assert_eq!(
            shape(
                "<!-- <div align=\"center\"> -->\n\na\n\n<div title=\"a > b\" align=\"center\">\n\nb"
            ),
            "a, c(b)"
        );
        assert_eq!(shape("<div <div\n\na"), "a");
    }

    #[test]
    fn headings_keep_their_place_in_the_contents() {
        let doc = doc(
            "<h1 align=\"center\">Name</h1>\n\n## One\n\n<details><summary>S</summary>\n\n## Inner\n\n</details>\n\n## Two\n",
        );
        let outline: Vec<(&str, usize)> = doc
            .outline
            .iter()
            .map(|item| (item.anchor.as_str(), item.block_index))
            .collect();
        assert_eq!(outline, [("name", 0), ("one", 1), ("two", 3)]);
        assert_eq!(doc.title.as_deref(), Some("Name"));
        assert_eq!(doc.anchor_block("inner"), Some(2));
        assert_eq!(doc.source_lines, [1, 3, 5, 11]);
    }

    #[test]
    fn a_less_than_sign_is_not_a_tag() {
        assert_eq!(
            shape("<details><summary>S</summary>when a < b</details>\n\n# Rest"),
            "d(S: when a < b), #Rest"
        );
        assert_eq!(
            shape("<details><summary>n < 5 isn't enough</summary>\n\nin\n\n</details>\n\nout"),
            "d(n < 5 isn't enough: in), out"
        );
    }

    #[test]
    fn paragraphs_nobody_closed_end_with_what_holds_them() {
        assert_eq!(
            shape("<ul><li><p>one<li><p>two</ul>\n\nout"),
            "[one | two], out"
        );
        assert_eq!(
            shape("<div align=\"center\"><p>a<p>b</div>\n\nout"),
            "c(a), c(b), out"
        );
        let quote = format!(
            "{:?}",
            doc("<blockquote><p>quoted</blockquote>\n\nout").blocks
        );
        assert!(quote.starts_with("[Quote("), "{quote}");
        let items = "<li>item".repeat(400);
        assert_eq!(
            shape(&format!(
                "<ul>{items}</ul><div align=\"center\">\n\nin\n\n</div>\n\nout"
            ))
            .rsplit_once("], ")
            .map(|(_, rest)| rest.to_string()),
            Some("c(in), out".to_string())
        );
    }

    #[test]
    fn absurd_nesting_keeps_the_text_and_the_stack() {
        let folds = "<details><summary>s</summary>\n\n".repeat(5000);
        for deep in [
            format!("{} deep", ">".repeat(50_000)),
            format!("{folds}deep"),
        ] {
            let shown = format!("{:?}", doc(&deep).blocks);
            assert!(shown.contains("deep"));
        }
    }
}
