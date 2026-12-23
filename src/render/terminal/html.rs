//! Lightweight HTML → [`Block`] conversion for the terminal walker.
//!
//! Many real-world READMEs wrap their header, badges, and navigation in raw
//! HTML (`<div align=center>`, `<img>`, `<a>`, `<picture>`). comrak hands these
//! through as `HtmlBlock`/`HtmlInline` nodes; here we walk the fragment DOM with
//! scraper and produce the same block model as the markdown path so the content
//! actually renders instead of vanishing. Center alignment (`align="center"`,
//! `<center>`, `text-align:center`) is honored via [`Block::Center`]; other
//! styling attributes are ignored — content, links, and structure are what
//! matter in a reader.

use std::ops::Range;

use ego_tree::NodeRef;
use scraper::Html;
use scraper::node::{Element, Node};

use crate::render::html::cells::Grid;
use crate::render::html::tags::{text, too_deep};
use crate::render::image::{self, PictureSize};
use crate::render::origin::DocumentOrigin;
use crate::render::semantics::heading_slug;

use super::model::{
    Align, Block, DescriptionItem, ItemMarker, LinkTarget, ListBlock, ListItem, Mods, Role, Span,
    TableBlock,
};

/// Elements nested deeper than this flatten to their text.
const MAX_DEPTH: usize = 64;

/// Convert an HTML fragment into blocks, registering link targets.
pub fn to_blocks(html: &str, links: &mut Vec<LinkTarget>) -> Vec<Block> {
    to_blocks_with_origin(html, links, None)
}

/// Convert an HTML fragment into blocks, resolving remote-relative references.
pub fn to_blocks_with_origin(
    html: &str,
    links: &mut Vec<LinkTarget>,
    origin: Option<&DocumentOrigin>,
) -> Vec<Block> {
    build(html, links, origin, false)
}

/// Like [`to_blocks_with_origin`], for HTML inside a line of text: images stay
/// in the line as their alt text.
pub fn to_inline_blocks(
    html: &str,
    links: &mut Vec<LinkTarget>,
    origin: Option<&DocumentOrigin>,
) -> Vec<Block> {
    build(html, links, origin, true)
}

fn build(
    html: &str,
    links: &mut Vec<LinkTarget>,
    origin: Option<&DocumentOrigin>,
    inline_only: bool,
) -> Vec<Block> {
    if too_deep(html) {
        return vec![Block::Paragraph(vec![Span::body(text(html))])];
    }
    let fragment = Html::parse_fragment(html);
    let mut builder = Builder {
        blocks: Vec::new(),
        inline: Vec::new(),
        links,
        inline_only,
        origin,
        depth: 0,
    };
    for child in fragment.tree.root().children() {
        builder.walk(child, Mods::default(), Role::Body, None);
    }
    builder.flush();
    builder.blocks
}

/// The tags in `html` as `(range, name, closes)`, skipping comments.
pub(super) fn tags(html: &str) -> impl Iterator<Item = (Range<usize>, String, bool)> + '_ {
    let mut from = 0;
    std::iter::from_fn(move || {
        loop {
            let start = from + html.get(from..)?.find('<')?;
            let rest = &html[start..];
            if rest.starts_with("<!--") {
                from = start + rest.find("-->").map_or(rest.len(), |end| end + 3);
                continue;
            }
            // In "a < b" it's only text.
            let named = rest[1..].trim_start_matches('/');
            if !named.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '!' || ch == '?') {
                from = start + 1;
                continue;
            }
            let end = start + tag_len(rest)?;
            from = end;
            let inner = &html[start + 1..end - 1];
            let closes = inner.starts_with('/');
            let name = inner
                .trim_start_matches('/')
                .split(|ch: char| ch == '/' || ch.is_whitespace())
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            return Some((start..end, name, closes));
        }
    })
}

/// Length of the tag `html` starts with. A `>` in a quoted value doesn't end
/// it. Quotes anywhere but at the start of a value are ordinary characters.
fn tag_len(html: &str) -> Option<usize> {
    let mut quote = None;
    let mut previous = ' ';
    for (at, ch) in html.char_indices() {
        match (quote, ch) {
            (None, '>') => return Some(at + 1),
            (None, '"' | '\'') if previous == '=' => quote = Some(ch),
            (Some(open), _) if open == ch => quote = None,
            _ => {}
        }
        if !ch.is_whitespace() {
            previous = ch;
        }
    }
    None
}

/// Elements that never have content.
pub(super) fn is_void(name: &str) -> bool {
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

struct Builder<'a> {
    blocks: Vec<Block>,
    inline: Vec<Span>,
    links: &'a mut Vec<LinkTarget>,
    /// True inside contexts that can only hold inline content (table cells), so
    /// images stay text placeholders instead of being promoted to image blocks.
    inline_only: bool,
    origin: Option<&'a DocumentOrigin>,
    depth: usize,
}

impl Builder<'_> {
    /// A builder for content that ends up inside one of this one's blocks.
    fn nested(&mut self, inline_only: bool) -> Builder<'_> {
        Builder {
            blocks: Vec::new(),
            inline: Vec::new(),
            links: self.links,
            inline_only,
            origin: self.origin,
            depth: self.depth,
        }
    }

    fn flush(&mut self) {
        if self.inline.is_empty() {
            return;
        }
        let spans = std::mem::take(&mut self.inline);
        if spans.iter().any(|s| !s.text.trim().is_empty()) {
            self.blocks.push(Block::Paragraph(spans));
        }
    }

    fn add_link(&mut self, url: &str) -> usize {
        let url = self.resolve_reference(url);
        let target = url.strip_prefix('#').map_or_else(
            || LinkTarget::Url(url.clone()),
            |anchor| LinkTarget::Anchor(anchor.to_string()),
        );
        self.links.push(target);
        self.links.len() - 1
    }

    fn children(&mut self, node: NodeRef<'_, Node>, mods: Mods, role: Role, link: Option<usize>) {
        for child in node.children() {
            self.walk(child, mods, role, link);
        }
    }

    fn resolve_reference(&self, target: &str) -> String {
        self.origin.map_or_else(
            || target.to_string(),
            |origin| origin.resolve_reference(target),
        )
    }

    fn walk(&mut self, node: NodeRef<'_, Node>, mods: Mods, role: Role, link: Option<usize>) {
        if self.depth >= MAX_DEPTH {
            let text = node.descendants().filter_map(|node| node.value().as_text());
            let text = collapse_whitespace(&text.map(|text| &**text).collect::<String>());
            self.inline.push(Span {
                text,
                role,
                mods,
                link,
            });
            return;
        }
        self.depth += 1;
        self.visit(node, mods, role, link);
        self.depth -= 1;
    }

    fn visit(&mut self, node: NodeRef<'_, Node>, mods: Mods, role: Role, link: Option<usize>) {
        match node.value() {
            Node::Text(text) => {
                let collapsed = collapse_whitespace(text);
                if !collapsed.is_empty() {
                    self.inline.push(Span {
                        text: collapsed,
                        role,
                        mods,
                        link,
                    });
                }
            }
            Node::Element(el) => self.element(node, el, mods, role, link),
            _ => self.children(node, mods, role, link),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn element(
        &mut self,
        node: NodeRef<'_, Node>,
        el: &Element,
        mods: Mods,
        role: Role,
        link: Option<usize>,
    ) {
        match el.name() {
            "br" => self.inline.push(Span {
                text: "\n".to_string(),
                role,
                mods,
                link,
            }),
            "strong" | "b" => self.children(node, mods.with_bold(), role, link),
            "em" | "i" | "cite" | "dfn" => self.children(node, mods.with_italic(), role, link),
            "u" | "ins" => self.children(node, mods.with_underline(), role, link),
            "del" | "s" | "strike" => self.children(node, mods.with_strikethrough(), role, link),
            "code" | "kbd" | "samp" | "tt" => self.children(node, mods, Role::InlineCode, link),
            "mark" => self.children(node, mods, Role::Highlight, link),
            "a" => {
                let id = el.attr("href").map(|href| self.add_link(href)).or(link);
                self.children(node, mods.with_underline(), Role::Link, id);
            }
            "img" => {
                let src = el.attr("src").unwrap_or_default();
                let resolved_src = self.resolve_reference(src);
                let alt = el.attr("alt").unwrap_or_default();
                let size = PictureSize::declared(el.attr("width"), el.attr("height"));
                // Logos and screenshots become pictures of their own. Badges
                // are SVG and come in rows, so they stay text.
                if (is_raster_src(&resolved_src) || is_large(size)) && !self.inline_only {
                    self.flush();
                    self.blocks.push(Block::Image {
                        src: resolved_src,
                        alt: Span {
                            text: alt.to_string(),
                            role: Role::Muted,
                            mods,
                            link,
                        },
                        size,
                    });
                } else {
                    let label = image::label(alt, src);
                    self.inline.push(Span {
                        text: format!("[{label}]"),
                        role: Role::Muted,
                        mods,
                        link,
                    });
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                let level = el.name()[1..].parse::<u8>().unwrap_or(1);
                let mut sub = self.nested(self.inline_only);
                sub.children(node, mods, Role::Heading(level), link);
                let spans = sub.inline;
                let anchor = heading_slug(&spans_text(&spans));
                let heading = Block::Heading {
                    level,
                    spans,
                    anchor,
                };
                self.blocks.push(if is_centered(el) {
                    heading.centered()
                } else {
                    heading
                });
            }
            "hr" => {
                self.flush();
                self.blocks.push(Block::Rule);
            }
            "ul" | "ol" => {
                self.flush();
                self.list(node, el.name() == "ol");
            }
            "table" => {
                self.flush();
                self.table(node);
            }
            "dl" => {
                self.flush();
                let mut items = Vec::new();
                self.terms(node, &mut items);
                if !items.is_empty() {
                    self.blocks.push(Block::DescriptionList(items));
                }
            }
            "details" => {
                self.flush();
                self.details(node, el.attr("open").is_some());
            }
            "blockquote" => {
                self.flush();
                let mut sub = self.nested(self.inline_only);
                sub.children(node, mods, Role::Quote, link);
                sub.flush();
                let blocks = sub.blocks;
                self.blocks.push(Block::Quote(blocks));
            }
            // Block containers: flush surrounding inline, recurse, flush again.
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "center"
            | "figure" | "figcaption" | "nav" | "summary" | "aside" => {
                self.flush();
                if el.name() == "center" || is_centered(el) {
                    let mut sub = self.nested(self.inline_only);
                    sub.children(node, mods, role, link);
                    sub.flush();
                    let blocks = sub.blocks;
                    self.blocks.extend(blocks.into_iter().map(Block::centered));
                } else {
                    self.children(node, mods, role, link);
                    self.flush();
                }
            }
            // Drop non-visual elements entirely.
            "script" | "style" | "head" | "title" | "noscript" => {}
            // Everything else (span, picture, source, td, th, li outside a list, …):
            // transparent — just descend.
            _ => self.children(node, mods, role, link),
        }
    }

    fn details(&mut self, node: NodeRef<'_, Node>, open: bool) {
        let mut summary = Vec::new();
        let mut body = Vec::new();

        for child in node.children() {
            let is_summary = matches!(child.value(), Node::Element(el) if el.name() == "summary");
            let mut sub = self.nested(false);
            if is_summary && summary.is_empty() {
                sub.children(child, Mods::default(), Role::Body, None);
                summary = sub.inline;
            } else {
                sub.walk(child, Mods::default(), Role::Body, None);
                sub.flush();
                body.extend(sub.blocks);
            }
        }

        self.blocks.push(Block::Details {
            summary,
            body,
            open,
        });
    }

    fn list(&mut self, node: NodeRef<'_, Node>, ordered: bool) {
        let mut items = Vec::new();
        let mut number = 1;
        for li in node.children() {
            let Node::Element(el) = li.value() else {
                continue;
            };
            if el.name() != "li" {
                continue;
            }
            let mut sub = self.nested(self.inline_only);
            sub.children(li, Mods::default(), Role::Body, None);
            sub.flush();
            if sub.blocks.is_empty() {
                continue;
            }
            let marker = if ordered {
                ItemMarker::Ordered(number)
            } else {
                ItemMarker::Bullet
            };
            number += 1;
            items.push(ListItem {
                marker,
                blocks: sub.blocks,
            });
        }
        if !items.is_empty() {
            self.blocks.push(Block::List(ListBlock {
                ordered,
                tight: true,
                items,
            }));
        }
    }

    fn table(&mut self, node: NodeRef<'_, Node>) {
        for caption in node.children().filter(|el| element_name(*el) == "caption") {
            self.children(caption, Mods::default(), Role::Muted, None);
            self.flush();
        }

        let grid = Grid::read(node);
        let is_mostly_gaps = grid.is_mostly_gaps();
        let mut aligns = vec![Align::None; grid.width];
        let mut rows: Vec<Vec<Vec<Span>>> = Vec::with_capacity(grid.rows.len());
        for (y, cells) in grid.rows.iter().enumerate() {
            let mut row: Vec<Vec<Span>> = Vec::new();
            for cell in cells {
                let is_named = cell.is_heading() && !(y == 0 && grid.has_header);
                let mods = if is_named {
                    Mods::default().with_bold()
                } else {
                    Mods::default()
                };
                let mut sub = self.nested(true);
                sub.children(cell.node, mods, Role::Body, None);
                sub.flush();
                let mut lines = Vec::new();
                cell_lines(sub.blocks, &mut lines);
                if !is_mostly_gaps {
                    row.resize(cell.column, Vec::new());
                }
                row.push(lines.join(&Span::body("\n")));
                if aligns[cell.column] == Align::None && cell.columns == 1 {
                    aligns[cell.column] = alignment(cell.node);
                }
            }
            rows.push(row);
        }
        if rows.is_empty() {
            return;
        }
        if is_mostly_gaps {
            let lines = rows.iter().map(|row| row.join(&Span::body("  ")));
            self.blocks.extend(lines.map(Block::Paragraph));
            return;
        }
        let header = if grid.has_header {
            rows.remove(0)
        } else {
            Vec::new()
        };
        self.blocks.push(Block::Table(TableBlock {
            aligns,
            header,
            rows,
        }));
    }

    fn terms(&mut self, node: NodeRef<'_, Node>, items: &mut Vec<DescriptionItem>) {
        for child in node.children() {
            let mut sub = self.nested(self.inline_only);
            match element_name(child) {
                "dt" => {
                    sub.children(child, Mods::default(), Role::Body, None);
                    let term = std::mem::take(&mut sub.inline);
                    items.push(DescriptionItem {
                        term,
                        details: Vec::new(),
                    });
                }
                "dd" => {
                    sub.children(child, Mods::default(), Role::Body, None);
                    sub.flush();
                    let details = std::mem::take(&mut sub.blocks);
                    match items.last_mut() {
                        Some(item) => item.details.extend(details),
                        None => items.push(DescriptionItem {
                            term: Vec::new(),
                            details,
                        }),
                    }
                }
                // Pairs may be grouped.
                "div" => self.terms(child, items),
                _ => {}
            }
        }
    }
}

fn element_name(node: NodeRef<'_, Node>) -> &str {
    node.value().as_element().map_or("", |el| el.name())
}

fn alignment(cell: NodeRef<'_, Node>) -> Align {
    let align = cell.value().as_element().and_then(|el| el.attr("align"));
    match align.map(str::to_ascii_lowercase).as_deref() {
        Some("left") => Align::Left,
        Some("center") => Align::Center,
        Some("right") => Align::Right,
        _ => Align::None,
    }
}

/// The content of a table cell as lines of text, which is all it can hold.
fn cell_lines(blocks: Vec<Block>, out: &mut Vec<Vec<Span>>) {
    for block in blocks {
        match block {
            Block::Paragraph(spans) | Block::Heading { spans, .. } => out.push(spans),
            Block::Quote(inner) | Block::Center(inner) => cell_lines(inner, out),
            Block::List(list) => {
                for item in list.items {
                    let first = out.len();
                    cell_lines(item.blocks, out);
                    let marker = match item.marker {
                        ItemMarker::Ordered(number) => format!("{number}. "),
                        _ => "\u{2022} ".to_string(),
                    };
                    if let Some(line) = out.get_mut(first) {
                        line.insert(0, Span::new(marker, Role::Muted, Mods::default()));
                    }
                }
            }
            Block::Table(table) => {
                for row in std::iter::once(table.header).chain(table.rows) {
                    if !row.is_empty() {
                        out.push(row.join(&Span::body("  ")));
                    }
                }
            }
            Block::Details { summary, body, .. } => {
                out.push(summary);
                cell_lines(body, out);
            }
            Block::Image { alt, .. } if !alt.text.is_empty() => out.push(vec![alt]),
            _ => {}
        }
    }
}

fn spans_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// Whether an image `src` points at a decodable raster image, judged by file
/// extension (ignoring any query string). SVG and extension-less endpoints
/// (e.g. shields.io badges) return false and stay inline placeholders.
pub(super) fn is_raster_src(src: &str) -> bool {
    let path = src.split(['?', '#']).next().unwrap_or(src);
    let ext = path.rsplit('.').next().unwrap_or("");
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif" | "ico"
    ) && path.contains('.')
}

/// Whether an image asks for more room than a badge would.
fn is_large(size: PictureSize) -> bool {
    match size {
        PictureSize::Natural => false,
        PictureSize::Width(px) => px >= 64,
        PictureSize::Height(px) => px >= 48,
        PictureSize::Share(_) => true,
    }
}

/// Whether an element requests center alignment via `align="center"` or an
/// inline `text-align: center` style. (`<center>` is handled by tag name.)
/// Whether an opening tag on its own asks for centering.
pub(super) fn opens_centered(tag: &str) -> bool {
    Html::parse_fragment(tag)
        .tree
        .nodes()
        .filter_map(|node| node.value().as_element())
        .any(|el| el.name() == "center" || is_centered(el))
}

fn is_centered(el: &Element) -> bool {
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

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_in_a_centered_div_is_a_centered_picture() {
        let mut links = Vec::new();
        let blocks = to_blocks(
            r#"<div align="center"><img src="logo.png" alt="Logo"><p>A <a href="https://x.io">link</a> here</p></div>"#,
            &mut links,
        );
        assert!(
            matches!(&blocks[0], Block::Center(inner) if matches!(&inner[0], Block::Image { alt, .. } if alt.text == "Logo")),
            "{blocks:?}"
        );
        let centered_text: String = blocks
            .iter()
            .filter_map(|b| match b {
                Block::Center(inner) => Some(inner),
                _ => None,
            })
            .flatten()
            .flat_map(|b| match b {
                Block::Paragraph(spans) => spans.iter().map(|s| s.text.clone()).collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        assert!(
            centered_text.contains("link"),
            "link text centered: {centered_text}"
        );
        assert_eq!(links.len(), 1, "one link registered");
    }

    #[test]
    fn images_with_a_size_are_pictures_even_without_a_file_type() {
        let sizes = |attributes: &str| {
            let html = format!("<p><img src=\"https://x.io/a1b2\" {attributes}></p>");
            to_blocks(&html, &mut Vec::new())
                .into_iter()
                .find_map(|block| match block {
                    Block::Image { size, .. } => Some(size),
                    _ => None,
                })
        };
        assert_eq!(sizes("width=600"), Some(PictureSize::Width(600)));
        assert_eq!(sizes("width='50%'"), Some(PictureSize::Share(50)));
        assert_eq!(sizes("width=120px height=9"), Some(PictureSize::Width(120)));
        assert_eq!(sizes("height=90"), Some(PictureSize::Height(90)));
        for badge in ["", "height=20", "width=32", "width=auto", "width=-5"] {
            assert_eq!(sizes(badge), None, "{badge}");
        }
    }

    #[test]
    fn badge_and_table_images_stay_inline_placeholders() {
        let mut links = Vec::new();
        // Extension-less shields.io badge: stays an inline placeholder.
        let badges = to_blocks(
            r#"<p><img src="https://img.shields.io/badge/Rust-2024-e135ff" alt="Rust"></p>"#,
            &mut links,
        );
        assert!(
            matches!(badges.first(), Some(Block::Paragraph(spans)) if spans.iter().any(|s| s.text.contains("[Rust]"))),
            "badge should be an inline placeholder, not an image block: {badges:?}"
        );

        // A raster image inside a table cell can't band, so it stays a
        // placeholder inside the table rather than vanishing.
        let table = to_blocks(
            r#"<table><tr><td><img src="shot.png" alt="Shot"></td></tr></table>"#,
            &mut links,
        );
        let cell = table
            .iter()
            .find_map(|b| {
                if let Block::Table(t) = b {
                    t.rows.first()
                } else {
                    None
                }
            })
            .and_then(|row| row.first())
            .expect("a table cell");
        assert!(
            cell.iter().any(|s| s.text.contains("[Shot]")),
            "table-cell image should stay a placeholder: {cell:?}"
        );
    }

    #[test]
    fn lowers_html_table() {
        let mut links = Vec::new();
        let blocks = to_blocks(
            "<table><tr><th>Feature</th><th>Status</th></tr><tr><td>Parsing</td><td>Done</td></tr></table>",
            &mut links,
        );
        let table = blocks
            .iter()
            .find_map(|b| {
                if let Block::Table(t) = b {
                    Some(t)
                } else {
                    None
                }
            })
            .expect("a table block");
        assert_eq!(table.header.len(), 2, "two header cells");
        assert_eq!(table.rows.len(), 1, "one data row");
        assert_eq!(table.rows[0].len(), 2, "two cells in the row");
    }

    #[test]
    fn lowers_details_to_foldable_block() {
        let mut links = Vec::new();
        let blocks = to_blocks(
            "<details><summary>More</summary><p>Hidden body</p></details>",
            &mut links,
        );

        let Some(Block::Details {
            summary,
            body,
            open,
        }) = blocks.first()
        else {
            panic!("expected details block: {blocks:?}");
        };
        assert!(!open);
        assert_eq!(spans_text(summary), "More");
        assert!(matches!(body.first(), Some(Block::Paragraph(_))));
    }

    #[test]
    fn centers_aligned_paragraph_and_heading() {
        let mut links = Vec::new();
        let blocks = to_blocks(
            r#"<h1 align="center">Title</h1><p align="center">tagline</p><p>normal</p>"#,
            &mut links,
        );
        // Centered heading is wrapped, normal paragraph is not.
        assert!(
            matches!(blocks.first(), Some(Block::Center(inner)) if matches!(inner.first(), Some(Block::Heading { level: 1, .. }))),
            "centered h1 should be wrapped in Center"
        );
        assert!(
            matches!(blocks.get(1), Some(Block::Center(_))),
            "centered paragraph should be wrapped in Center"
        );
        assert!(
            matches!(blocks.get(2), Some(Block::Paragraph(_))),
            "unaligned paragraph stays a plain Paragraph"
        );
    }

    #[test]
    fn centers_via_style_and_center_tag() {
        let mut links = Vec::new();
        let blocks = to_blocks(
            r#"<div style="text-align: center">styled</div><center>tagged</center>"#,
            &mut links,
        );
        assert!(matches!(blocks.first(), Some(Block::Center(_))));
        assert!(matches!(blocks.get(1), Some(Block::Center(_))));
    }

    #[test]
    fn renders_heading_and_list() {
        let mut links = Vec::new();
        let blocks = to_blocks(
            "<h2>Title</h2><ul><li>one</li><li>two</li></ul>",
            &mut links,
        );
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, Block::Heading { level: 2, .. }))
        );
        assert!(blocks.iter().any(|b| matches!(b, Block::List(_))));
    }

    #[test]
    fn absurd_nesting_keeps_the_text_and_the_stack() {
        for (open, count) in [("<b>", 400), ("<b>", 50_000), ("<table><tr><td>", 20_000)] {
            let blocks = to_blocks(&format!("{}deep", open.repeat(count)), &mut Vec::new());
            let shown = format!("{blocks:?}");
            assert!(shown.contains("deep"), "{open} {count}");
        }
        let list = "<li>item".repeat(2000);
        let blocks = to_blocks(&format!("<ul>{list}</ul>"), &mut Vec::new());
        assert!(matches!(&blocks[0], Block::List(list) if list.items.len() == 2000));
    }

    #[test]
    fn a_table_knows_its_header_and_alignment() {
        let table = |html: &str| match to_blocks(html, &mut Vec::new()).remove(0) {
            Block::Table(table) => table,
            other => panic!("expected a table: {other:?}"),
        };
        // Headings of rows don't make the first row a header.
        let named = table("<table><tr><th>a<td>1<tr><th>b<td align=right>2</table>");
        assert!(named.header.is_empty());
        assert!(named.rows.iter().all(|row| row[0][0].mods.bold));
        assert_eq!(named.aligns, [Align::None, Align::Right]);
    }

    #[test]
    fn definition_lists_pair_terms_with_meanings() {
        let html = "<dl><dt>a<dd>one<div><dt>b<dd>two</div></dl>";
        let blocks = to_blocks(html, &mut Vec::new());
        let Some(Block::DescriptionList(items)) = blocks.first() else {
            panic!("expected terms: {blocks:?}");
        };
        let terms: Vec<_> = items.iter().map(|item| spans_text(&item.term)).collect();
        assert_eq!(terms, ["a", "b"]);
        assert!(items.iter().all(|item| item.details.len() == 1));
    }

    /// The cells of the first table, a row per line.
    fn cells(html: &str) -> String {
        let blocks = to_blocks(html, &mut Vec::new());
        let Some(Block::Table(table)) = blocks.first() else {
            panic!("expected a table: {blocks:?}");
        };
        let rows = std::iter::once(&table.header).chain(&table.rows);
        let rows = rows.filter(|row| !row.is_empty()).map(|row| {
            let cells: Vec<String> = row.iter().map(|cell| spans_text(cell)).collect();
            cells.join(" | ")
        });
        rows.collect::<Vec<_>>().join(" / ")
    }

    #[test]
    fn cells_keep_whatever_is_in_them() {
        assert_eq!(
            cells(
                "<table><thead><tr><th><p>a</p></th><th>b</th></tr></thead><tbody><tr><td><div>one</div><div>two</div></td><td><ul><li>x<li>y</ul></td></tr></tbody></table>"
            ),
            "a | b / one\ntwo | \u{2022} x\n\u{2022} y"
        );
        assert_eq!(
            cells(
                "<table><tr><th rowspan=2>name<th colspan=2>size<tr><th>w<th>h<tr><td>a<td>1<td>2</table>"
            ),
            "name | size /  | w | h / a | 1 | 2"
        );
        assert_eq!(
            cells(
                "<table><tr><td>out<table><tr><td>in</td><td>ner</td></tr></table></td></tr></table>"
            ),
            "out\nin  ner"
        );
        assert_eq!(
            cells(
                "<table><tr><td><details><summary>more</summary><img src=\"a.png\" alt=\"a cat\"></details></td></tr></table>"
            ),
            "more\na cat"
        );
    }

    #[test]
    fn a_caption_goes_above_its_table() {
        let blocks = to_blocks(
            "<table><caption>Table 1: <b>speeds</b></caption><tr><td>1</td></tr></table>",
            &mut Vec::new(),
        );
        let [Block::Paragraph(caption), Block::Table(_)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        assert_eq!(spans_text(caption), "Table 1: speeds");
    }

    #[test]
    fn tables_in_tables_take_no_longer_than_they_should() {
        let start = std::time::Instant::now();
        assert!(cells(&format!("{}deep", "<table><tr><td>".repeat(60))).contains("deep"));
        assert!(start.elapsed().as_secs() < 5);
    }

    #[test]
    fn only_tags_are_tags() {
        let names = |html: &str| -> Vec<String> { tags(html).map(|(_, name, _)| name).collect() };
        assert_eq!(names("a < b</p>"), ["p"]);
        assert_eq!(names("5<6 and n <= 5 isn't</b> <3"), ["b"]);
        assert_eq!(names("<a title=\"x > y\" it's>z</a>"), ["a", "a"]);
        assert_eq!(names("<a title = 'x > y'><br/>"), ["a", "br"]);
    }
}
