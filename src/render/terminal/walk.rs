//! Lower a comrak AST into a [`RenderedDoc`].
//!
//! This is the terminal counterpart to the Typst emitter in
//! [`crate::render::markdown`]. It walks the same AST but builds a
//! width-independent block model whose inline runs carry semantic roles. The
//! two walkers are kept honest by parity fixtures rather than a shared trait;
//! see the terminal-reader plan §2.1.

use std::collections::{BTreeMap, HashMap};

use comrak::nodes::{AstNode, ListType, NodeValue, TableAlignment};

use crate::render::anchors;
use crate::render::image::{self, PictureSize};
use crate::render::markdown::html_within;
use crate::render::origin::DocumentOrigin;
use crate::render::semantics::{code_fence_language, heading_slug, wikilink_target};
use crate::warnings::{SilkprintWarning, WarningCollector};

use super::containers::Containers;
use super::highlight::plain_block;
use super::model::{
    AlertKind, Align, Block, DescriptionItem, ItemMarker, LinkTarget, ListBlock, ListItem, Mods,
    OutlineItem, Picture, RenderedDoc, Role, Span,
};

/// Walk the AST into a `RenderedDoc`.
pub fn walk<'a>(root: &'a AstNode<'a>, warnings: &mut WarningCollector) -> RenderedDoc {
    walk_with_origin(root, warnings, None)
}

/// Walk the AST into a `RenderedDoc`, resolving relative remote references.
pub fn walk_with_origin<'a>(
    root: &'a AstNode<'a>,
    warnings: &mut WarningCollector,
    origin: Option<&DocumentOrigin>,
) -> RenderedDoc {
    let footnotes = collect_footnotes(root, warnings, origin);
    let mut walker = Walker {
        warnings,
        footnotes,
        footnote_order: Vec::new(),
        doc: RenderedDoc::default(),
        origin,
        depth: 0,
        folded: Vec::new(),
        _marker: std::marker::PhantomData,
    };

    let (mut source_lines, mut blocks): (Vec<usize>, Vec<Block>) =
        walker.siblings(root).into_iter().unzip();
    let end = source_lines.last().copied().unwrap_or(1);
    walker.append_footnotes(&mut blocks);
    source_lines.resize(blocks.len(), end);

    let folded = walker.folded;
    let mut doc = walker.doc;
    doc.places = places(root, &source_lines, &folded);
    dedupe_anchors(&mut blocks, &mut HashMap::new());
    doc.source_lines = source_lines;
    doc.title = first_heading_text(&blocks);
    doc.outline = build_outline(&blocks);
    doc.blocks = blocks;
    doc.origin = origin.cloned();
    doc
}

/// The block that each named place is in, by its key. The first one counts.
fn places<'a>(root: &'a AstNode<'a>, starts: &[usize], folded: &[usize]) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for (node, keys) in anchors::by_block(root) {
        let line = node.data.borrow().sourcepos.start.line;
        let block = block_at(starts, line, folded.contains(&line));
        for key in keys {
            out.entry(key).or_insert(block);
        }
    }
    out
}

/// The block that starts on a source line. What shows nothing has none, and
/// then the next one is meant, or the fold it's in.
fn block_at(starts: &[usize], line: usize, in_fold: bool) -> usize {
    let at = starts.partition_point(|start| *start < line);
    if starts.get(at) != Some(&line) && in_fold {
        return at.saturating_sub(1);
    }
    at.min(starts.len().saturating_sub(1))
}

/// Blocks and inlines nested deeper than this flatten to their text.
const MAX_DEPTH: usize = 64;

struct Walker<'a, 'w> {
    warnings: &'w mut WarningCollector,
    footnotes: HashMap<String, Vec<Block>>,
    footnote_order: Vec<String>,
    doc: RenderedDoc,
    origin: Option<&'w DocumentOrigin>,
    depth: usize,
    /// The lines of the top-level nodes that went into a fold.
    folded: Vec<usize>,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a> Walker<'a, '_> {
    // ─── Block level ─────────────────────────────────────────────

    fn block_children(&mut self, node: &'a AstNode<'a>) -> Vec<Block> {
        self.siblings(node)
            .into_iter()
            .map(|(_, block)| block)
            .collect()
    }

    /// The blocks under `node`, each with the source line it starts on.
    fn siblings(&mut self, node: &'a AstNode<'a>) -> Vec<(usize, Block)> {
        if self.depth >= MAX_DEPTH {
            let mut text = String::new();
            collect_text(node, &mut text);
            let line = node.data.borrow().sourcepos.start.line;
            return vec![(line, Block::Paragraph(vec![Span::body(text)]))];
        }
        self.depth += 1;
        let mut out = Containers::default();
        for child in node.children() {
            let data = child.data.borrow();
            let line = data.sourcepos.start.line;
            if let NodeValue::HtmlBlock(html) = &data.value {
                out.html(line, &html.literal, |fragment| self.html_blocks(fragment));
                self.note_fold(line, &out);
            } else {
                drop(data);
                let mut blocks = Vec::new();
                self.block_node(child, &mut blocks);
                out.markdown(line, blocks);
                self.note_fold(line, &out);
                if out.is_open() {
                    out.close_from_within(&html_within(child));
                }
            }
        }
        self.depth -= 1;
        out.finish()
    }

    fn note_fold(&mut self, line: usize, out: &Containers) {
        if self.depth == 1 && out.in_fold() {
            self.folded.push(line);
        }
    }

    fn html_blocks(&mut self, html: &str) -> Vec<Block> {
        super::html::to_blocks_with_origin(html, &mut self.doc.links, self.origin)
    }

    fn block_node(&mut self, node: &'a AstNode<'a>, out: &mut Vec<Block>) {
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Document | NodeValue::Item(_) | NodeValue::TaskItem(_) => {
                out.extend(self.block_children(node));
            }
            NodeValue::FrontMatter(_) | NodeValue::FootnoteDefinition(_) => {}

            NodeValue::Paragraph => self.paragraph(node, out),

            NodeValue::Heading(h) => {
                let mut spans = self.inline_children(node);
                // Plain text in a heading takes the heading color; inline code
                // and links keep their own roles.
                for span in &mut spans {
                    if span.role == Role::Body {
                        span.role = Role::Heading(h.level);
                    }
                }
                let title = spans_to_text(&spans);
                let anchor = heading_slug(&title);
                out.push(Block::Heading {
                    level: h.level,
                    spans,
                    anchor,
                });
            }

            NodeValue::ThematicBreak(_) => out.push(Block::Rule),

            NodeValue::CodeBlock(cb) => {
                let lang_token = code_fence_language(&cb.info);
                if lang_token == "math" {
                    out.push(Block::Math {
                        source: cb.literal.trim().to_string(),
                        display: true,
                    });
                } else if lang_token == "csv"
                    && let Some(rows) = crate::render::csv::parse_rows(&cb.literal)
                {
                    out.push(csv_table_block(rows));
                } else {
                    let lang = (!lang_token.is_empty()).then(|| lang_token.to_string());
                    let lines = plain_block(&cb.literal);
                    out.push(Block::CodeBlock { lang, lines });
                }
            }

            NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => {
                let inner = self.block_children(node);
                out.push(Block::Quote(inner));
            }

            NodeValue::List(list) => {
                out.push(self.list_block(node, list.list_type, list.tight, list.start));
            }

            NodeValue::Table(t) => out.push(self.table_block(node, &t.alignments)),

            NodeValue::Alert(a) => {
                let kind = alert_kind(a.alert_type);
                let title = a
                    .title
                    .clone()
                    .unwrap_or_else(|| a.alert_type.default_title().to_string());
                let body = self.block_children(node);
                out.push(Block::Alert { kind, title, body });
            }

            NodeValue::DescriptionList => out.push(self.description_list(node)),

            NodeValue::Math(m) => out.push(Block::Math {
                source: m.literal.trim().to_string(),
                display: m.display_math,
            }),

            NodeValue::HtmlBlock(html) => out.extend(self.html_blocks(&html.literal)),

            // Anything else at block position is treated as inline content.
            _ => {
                let spans = self.inline_children(node);
                if !spans.is_empty() {
                    out.push(Block::Paragraph(spans));
                }
            }
        }
    }

    fn paragraph(&mut self, node: &'a AstNode<'a>, out: &mut Vec<Block>) {
        let children: Vec<&'a AstNode<'a>> = node.children().collect();
        for part in self.around_pictures(&children) {
            self.paragraph_part(part, out);
        }
    }

    /// Cuts a paragraph above and below each picture that has a line to itself,
    /// as one with a caption after a `<br>` does.
    fn around_pictures<'n>(&self, nodes: &'n [&'a AstNode<'a>]) -> Vec<&'n [&'a AstNode<'a>]> {
        let lines = hard_lines(nodes);
        if lines.len() < 2 || !lines.iter().any(|line| self.is_picture(line)) {
            return vec![nodes];
        }
        let mut parts = Vec::new();
        let mut text: Option<std::ops::Range<usize>> = None;
        let mut start = 0;
        for line in lines {
            // The break after a line belongs to neither part.
            let range = start..start + line.len();
            start = range.end + 1;
            if self.is_picture(line) {
                parts.extend(text.take().map(|range| trimmed(&nodes[range])));
                parts.push(trimmed(line));
            } else {
                text = Some(text.map_or(range.start, |text| text.start)..range.end);
            }
        }
        parts.extend(text.map(|range| trimmed(&nodes[range])));
        parts.retain(|part| !part.is_empty());
        parts
    }

    /// Whether a line holds nothing but pictures. Badges don't count.
    fn is_picture(&self, nodes: &[&'a AstNode<'a>]) -> bool {
        let nodes = trimmed(nodes);
        if let [node] = nodes {
            let inner = match &node.data.borrow().value {
                NodeValue::Link(_) if node.children().count() == 1 => node.first_child(),
                _ => Some(*node),
            };
            if let Some(inner) = inner
                && let NodeValue::Image(picture) = &inner.data.borrow().value
            {
                return super::html::is_raster_src(&self.resolve_reference(&picture.url));
            }
        }
        only_html(nodes).is_some_and(|html| {
            let blocks = super::html::to_blocks_with_origin(&html, &mut Vec::new(), self.origin);
            !blocks.is_empty() && blocks.iter().all(|it| matches!(it, Block::Image { .. }))
        })
    }

    fn paragraph_part(&mut self, children: &[&'a AstNode<'a>], out: &mut Vec<Block>) {
        // Standalone image: a paragraph whose only child is an image.
        if children.len() == 1
            && let NodeValue::Image(link) = &children[0].data.borrow().value
        {
            let mut alt = String::new();
            collect_text(children[0], &mut alt);
            out.push(Block::Image {
                src: self.resolve_reference(&link.url),
                alt: Span::new(alt, Role::Muted, Mods::default()),
                size: PictureSize::Natural,
            });
            return;
        }

        // A linked picture alone in a paragraph is still a picture. Badges are
        // rarely raster files, so they stay text.
        if let Some(block) = self.linked_image(children) {
            out.push(block);
            return;
        }

        // Nothing but tags, such as `<a href="..."><img src="..."></a>`.
        if let Some(html) = only_html(children) {
            out.extend(self.html_blocks(&html));
            return;
        }

        // Display math alone in a paragraph becomes a math block.
        if children.len() == 1
            && let NodeValue::Math(m) = &children[0].data.borrow().value
            && m.display_math
        {
            out.push(Block::Math {
                source: m.literal.trim().to_string(),
                display: true,
            });
            return;
        }

        if let Some(lines) = field_stack(children) {
            let span_lines = lines
                .iter()
                .map(|line| self.inlines_of(line))
                .filter(|spans| !spans.is_empty())
                .collect::<Vec<_>>();
            if span_lines.len() >= 2 {
                out.push(Block::FieldStack(span_lines));
                return;
            }
        }

        let spans = self.inlines_of(children);
        if !spans.is_empty() {
            out.push(Block::Paragraph(spans));
        }
    }

    fn list_block(
        &mut self,
        node: &'a AstNode<'a>,
        list_type: ListType,
        tight: bool,
        start: usize,
    ) -> Block {
        let ordered = list_type == ListType::Ordered;
        let mut items = Vec::new();
        let mut number = start.max(1);

        for child in node.children() {
            let value = child.data.borrow().value.clone();
            match value {
                NodeValue::Item(_) => {
                    let blocks = self.block_children(child);
                    let marker = if ordered {
                        ItemMarker::Ordered(number)
                    } else {
                        ItemMarker::Bullet
                    };
                    number += 1;
                    items.push(ListItem { marker, blocks });
                }
                NodeValue::TaskItem(task) => {
                    let blocks = self.block_children(child);
                    items.push(ListItem {
                        marker: ItemMarker::Task(task.symbol.is_some()),
                        blocks,
                    });
                }
                _ => {}
            }
        }

        Block::List(ListBlock {
            ordered,
            tight,
            items,
        })
    }

    fn table_block(&mut self, node: &'a AstNode<'a>, alignments: &[TableAlignment]) -> Block {
        let aligns = alignments.iter().map(|a| convert_align(*a)).collect();
        let mut header = Vec::new();
        let mut rows = Vec::new();

        let mut pictures = BTreeMap::new();

        for (y, row) in node.children().enumerate() {
            let is_header =
                matches!(&row.data.borrow().value, NodeValue::TableRow(row) if row.header);
            let mut cells: Vec<Vec<Span>> = Vec::new();
            for (x, cell) in row.children().enumerate() {
                let nodes: Vec<_> = cell.children().collect();
                if let Some(picture) = self.picture_in_cell(trimmed(&nodes)) {
                    pictures.insert((y, x), picture);
                }
                cells.push(self.inlines_of(&nodes));
            }
            if is_header {
                if cells.iter().any(|c| !spans_to_text(c).trim().is_empty()) {
                    header = cells;
                }
            } else {
                rows.push(cells);
            }
        }

        Block::Table(super::model::TableBlock {
            aligns,
            header,
            rows,
            pictures,
        })
    }

    /// The picture that a table cell opens with.
    fn picture_in_cell(&mut self, nodes: &[&'a AstNode<'a>]) -> Option<Picture> {
        // In HTML, a picture with a link is three nodes.
        let end = [nodes.len(), 1, 3]
            .into_iter()
            .find(|end| self.is_picture(nodes.get(..*end).unwrap_or_default()))?;
        let mut blocks = Vec::new();
        self.paragraph_part(&nodes[..end], &mut blocks);
        let [block] = &blocks[..] else { return None };
        Picture::new(block, self.inlines_of(&nodes[end..]))
    }

    fn description_list(&mut self, node: &'a AstNode<'a>) -> Block {
        let mut items = Vec::new();
        for item in node.children() {
            if !matches!(&item.data.borrow().value, NodeValue::DescriptionItem(_)) {
                continue;
            }
            let mut term = Vec::new();
            let mut details = Vec::new();
            for part in item.children() {
                let value = part.data.borrow().value.clone();
                match value {
                    NodeValue::DescriptionTerm => term = self.inline_children(part),
                    NodeValue::DescriptionDetails => details.extend(self.block_children(part)),
                    _ => {}
                }
            }
            // Another definition of the same term comes without one.
            if term.is_empty()
                && let Some(DescriptionItem { details: known, .. }) = items.last_mut()
            {
                known.extend(details);
            } else {
                items.push(DescriptionItem { term, details });
            }
        }
        Block::DescriptionList(items)
    }

    // ─── Inline level ────────────────────────────────────────────

    fn linked_image(&mut self, children: &[&'a AstNode<'a>]) -> Option<Block> {
        let [node] = children else { return None };
        let NodeValue::Link(target) = &node.data.borrow().value else {
            return None;
        };
        let image = node.first_child()?;
        if image.next_sibling().is_some() {
            return None;
        }
        let data = image.data.borrow();
        let NodeValue::Image(link) = &data.value else {
            return None;
        };
        let src = self.resolve_reference(&link.url);
        if !super::html::is_raster_src(&src) {
            return None;
        }
        let mut alt = String::new();
        collect_text(image, &mut alt);
        let url = self.resolve_reference(&target.url);
        let link = Some(self.doc.add_link(LinkTarget::from_url(&url)));
        let alt = Span {
            link,
            ..Span::new(alt, Role::Muted, Mods::default())
        };
        Some(Block::Image {
            src,
            alt,
            size: PictureSize::Natural,
        })
    }

    fn inline_children(&mut self, node: &'a AstNode<'a>) -> Vec<Span> {
        let children: Vec<&'a AstNode<'a>> = node.children().collect();
        self.inlines_of(&children)
    }

    fn inlines_of(&mut self, nodes: &[&'a AstNode<'a>]) -> Vec<Span> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < nodes.len() {
            if let NodeValue::HtmlInline(html) = &nodes[i].data.borrow().value
                && is_opening_html_tag(html)
            {
                let mut buf = html.clone();
                let mut depth = 1_usize;
                i += 1;
                while i < nodes.len() && depth > 0 {
                    match &nodes[i].data.borrow().value {
                        NodeValue::HtmlInline(s) => {
                            buf.push_str(s);
                            if is_opening_html_tag(s) {
                                depth += 1;
                            } else if is_closing_html_tag(s) {
                                depth = depth.saturating_sub(1);
                            }
                        }
                        NodeValue::Text(t) => buf.push_str(t),
                        _ => break,
                    }
                    i += 1;
                }
                out.extend(inline_html_spans(
                    &buf,
                    &mut self.doc.links,
                    self.origin,
                    self.warnings,
                ));
                continue;
            }
            let child = nodes[i];
            self.inline_node(child, Role::Body, Mods::default(), None, &mut out);
            i += 1;
        }
        out
    }

    fn inline_node(
        &mut self,
        node: &'a AstNode<'a>,
        role: Role,
        mods: Mods,
        link: Option<usize>,
        out: &mut Vec<Span>,
    ) {
        let value = node.data.borrow().value.clone();
        let plain = |text: String| Span {
            text,
            role,
            mods,
            link,
        };
        match value {
            NodeValue::Text(t) => out.push(plain(t.to_string())),
            NodeValue::SoftBreak => out.push(plain(" ".to_string())),
            NodeValue::LineBreak => out.push(plain("\n".to_string())),
            NodeValue::Strong(_) => self.inline_kids(node, role, mods.with_bold(), link, out),
            NodeValue::Emph(_) => self.inline_kids(node, role, mods.with_italic(), link, out),
            NodeValue::Strikethrough(_) | NodeValue::SpoileredText => {
                self.inline_kids(node, role, mods.with_strikethrough(), link, out);
            }
            NodeValue::Underline => self.inline_kids(node, role, mods.with_underline(), link, out),
            NodeValue::Superscript | NodeValue::Subscript => {
                let up = matches!(value, NodeValue::Superscript);
                let start = out.len();
                self.inline_kids(node, role, mods, link, out);
                for span in &mut out[start..] {
                    span.text = script(&span.text, up);
                }
            }
            NodeValue::Highlight => self.inline_kids(node, Role::Highlight, mods, link, out),
            NodeValue::Code(c) => out.push(Span {
                text: c.literal,
                role: Role::InlineCode,
                mods,
                link,
            }),
            NodeValue::Link(l) => {
                let url = self.resolve_reference(&l.url);
                let id = self.doc.add_link(LinkTarget::from_url(&url));
                self.inline_kids(node, Role::Link, mods.with_underline(), Some(id), out);
            }
            NodeValue::WikiLink(w) => {
                let url = self.resolve_reference(&wikilink_target(&w.url));
                let id = self.doc.add_link(LinkTarget::from_url(&url));
                self.inline_kids(node, Role::Link, mods.with_underline(), Some(id), out);
            }
            NodeValue::Image(l) => {
                let mut alt = String::new();
                collect_text(node, &mut alt);
                let label = image::label(&alt, &l.url);
                out.push(Span {
                    text: format!("[{label}]"),
                    role: Role::Muted,
                    mods,
                    link,
                });
            }
            NodeValue::Math(m) => out.push(Span {
                text: m.literal.trim().to_string(),
                role: Role::Math,
                mods,
                link,
            }),
            NodeValue::FootnoteReference(f) => {
                let n = self.footnote_number(&f.name);
                let id = self.doc.add_link(LinkTarget::Anchor(footnote_anchor(n)));
                out.push(Span {
                    text: script(&n.to_string(), true),
                    role: Role::Link,
                    mods: Mods::default(),
                    link: Some(id),
                });
            }
            NodeValue::ShortCode(s) => out.push(plain(s.emoji)),
            NodeValue::HtmlInline(h) => {
                if let Some(text) = inline_html_text(&h) {
                    if !text.is_empty() {
                        out.push(plain(text));
                    }
                } else {
                    out.extend(inline_html_spans(
                        &h,
                        &mut self.doc.links,
                        self.origin,
                        self.warnings,
                    ));
                }
            }
            // Transparent / block-ish containers: descend.
            _ => self.inline_kids(node, role, mods, link, out),
        }
    }

    fn inline_kids(
        &mut self,
        node: &'a AstNode<'a>,
        role: Role,
        mods: Mods,
        link: Option<usize>,
        out: &mut Vec<Span>,
    ) {
        if self.depth >= MAX_DEPTH {
            let mut text = String::new();
            collect_text(node, &mut text);
            out.push(Span {
                text,
                role,
                mods,
                link,
            });
            return;
        }
        self.depth += 1;
        for child in node.children() {
            self.inline_node(child, role, mods, link, out);
        }
        self.depth -= 1;
    }

    // ─── Footnotes ───────────────────────────────────────────────

    fn footnote_number(&mut self, name: &str) -> usize {
        if let Some(pos) = self.footnote_order.iter().position(|n| n == name) {
            return pos + 1;
        }
        if !self.footnotes.contains_key(name) {
            self.warnings.push(SilkprintWarning::FootnoteNotFound {
                name: name.to_string(),
            });
        }
        self.footnote_order.push(name.to_string());
        self.footnote_order.len()
    }

    fn append_footnotes(&mut self, blocks: &mut Vec<Block>) {
        if self.footnote_order.is_empty() {
            return;
        }
        blocks.push(Block::Rule);
        let order = std::mem::take(&mut self.footnote_order);
        for (idx, name) in order.iter().enumerate() {
            let n = idx + 1;
            let mut def = self.footnotes.get(name).cloned().unwrap_or_default();
            prefix_footnote_number(&mut def, n);
            self.doc.anchors.insert(footnote_anchor(n), blocks.len());
            blocks.extend(def);
        }
    }

    fn resolve_reference(&self, target: &str) -> String {
        self.origin.map_or_else(
            || target.to_string(),
            |origin| origin.resolve_reference(target),
        )
    }
}

// ─── Free helpers ────────────────────────────────────────────────

fn collect_footnotes<'a>(
    root: &'a AstNode<'a>,
    warnings: &mut WarningCollector,
    origin: Option<&DocumentOrigin>,
) -> HashMap<String, Vec<Block>> {
    let mut map = HashMap::new();
    for node in root.descendants() {
        let name = match &node.data.borrow().value {
            NodeValue::FootnoteDefinition(def) => def.name.clone(),
            _ => continue,
        };
        let mut sub = Walker {
            warnings,
            footnotes: HashMap::new(),
            footnote_order: Vec::new(),
            doc: RenderedDoc::default(),
            origin,
            depth: 0,
            folded: Vec::new(),
            _marker: std::marker::PhantomData,
        };
        let blocks = sub.block_children(node);
        map.insert(name, blocks);
    }
    map
}

fn prefix_footnote_number(blocks: &mut [Block], n: usize) {
    if let Some(Block::Paragraph(spans)) = blocks.first_mut() {
        spans.insert(
            0,
            Span::new(
                format!("{} ", script(&n.to_string(), true)),
                Role::Link,
                Mods::default(),
            ),
        );
    }
}

/// Anchor of footnote `n`'s definition.
fn footnote_anchor(n: usize) -> String {
    format!("fn-{n}")
}

/// Unicode super/subscript, or caret/underscore notation when Unicode has no
/// glyphs for it.
fn script(text: &str, up: bool) -> String {
    super::mathunicode::prose_script(text, up)
        .unwrap_or_else(|| format!("{}{text}", if up { '^' } else { '_' }))
}

fn first_heading_text(blocks: &[Block]) -> Option<String> {
    blocks.iter().find_map(|b| match b.uncentered() {
        Block::Heading {
            level: 1, spans, ..
        } => Some(spans_to_text(spans)),
        _ => None,
    })
}

/// Repeated headings get `-1`, `-2` suffixes, matching GitHub, so every
/// outline entry has its own anchor.
fn dedupe_anchors(blocks: &mut [Block], seen: &mut HashMap<String, usize>) {
    for block in blocks {
        match block {
            Block::Heading { anchor, .. } => {
                let count = seen.entry(anchor.clone()).or_default();
                if *count > 0 {
                    *anchor = format!("{anchor}-{count}");
                }
                *count += 1;
            }
            Block::Center(inner) | Block::Details { body: inner, .. } => {
                dedupe_anchors(inner, seen);
            }
            _ => {}
        }
    }
}

fn build_outline(blocks: &[Block]) -> Vec<OutlineItem> {
    blocks
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| match b.uncentered() {
            Block::Heading {
                level,
                spans,
                anchor,
            } => Some(OutlineItem {
                level: *level,
                title: spans_to_text(spans),
                anchor: anchor.clone(),
                block_index: idx,
            }),
            _ => None,
        })
        .collect()
}

pub(super) fn spans_to_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

fn convert_align(a: TableAlignment) -> Align {
    match a {
        TableAlignment::Left => Align::Left,
        TableAlignment::Center => Align::Center,
        TableAlignment::Right => Align::Right,
        TableAlignment::None => Align::None,
    }
}

fn csv_table_block(rows: Vec<Vec<String>>) -> Block {
    let align = |is_number| if is_number { Align::Right } else { Align::None };
    let aligns: Vec<Align> = crate::render::csv::number_columns(&rows)
        .into_iter()
        .map(align)
        .collect();
    let columns = aligns.len();
    let mut rows = rows.into_iter().map(|row| pad_row(row, columns));
    let header = rows
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|cell| vec![Span::body(cell)])
        .collect();
    let rows = rows
        .map(|row| row.into_iter().map(|cell| vec![Span::body(cell)]).collect())
        .collect();

    Block::Table(super::model::TableBlock {
        aligns,
        header,
        rows,
        pictures: BTreeMap::new(),
    })
}

fn pad_row(mut row: Vec<String>, columns: usize) -> Vec<String> {
    row.resize(columns, String::new());
    row
}

fn alert_kind(t: comrak::nodes::AlertType) -> AlertKind {
    use comrak::nodes::AlertType;
    match t {
        AlertType::Tip => AlertKind::Tip,
        AlertType::Important => AlertKind::Important,
        AlertType::Warning => AlertKind::Warning,
        AlertType::Caution => AlertKind::Caution,
        // Note, and any kind comrak adds later.
        _ => AlertKind::Note,
    }
}

fn collect_text<'a>(node: &'a AstNode<'a>, buf: &mut String) {
    for child in node.descendants() {
        if let NodeValue::Text(t) = &child.data.borrow().value {
            buf.push_str(t);
        }
    }
}

/// Render a small set of inline HTML tags to plain text; `None` means the tag
/// is unsupported (the caller warns).
fn inline_html_text(html: &str) -> Option<String> {
    let trimmed = html.trim();
    if !trimmed.starts_with('<') {
        return Some(decode_entities(trimmed));
    }
    match tag_name(trimmed).as_str() {
        "br" => Some("\n".to_string()),
        // Closing tags, and emphasis we can safely drop.
        "b" | "strong" | "i" | "em" | "u" | "code" | "span" | "sub" | "sup" => Some(String::new()),
        _ => None,
    }
}

fn inline_html_spans(
    html: &str,
    links: &mut Vec<LinkTarget>,
    origin: Option<&DocumentOrigin>,
    warnings: &mut WarningCollector,
) -> Vec<Span> {
    let blocks = super::html::to_inline_blocks(html, links, origin);
    let mut spans = Vec::new();
    flatten_inline_blocks(&blocks, &mut spans);
    let tag = tag_name(html);
    if spans.is_empty() && has_own_content(&tag) {
        warnings.push(SilkprintWarning::UnsupportedHtmlTag { tag });
    }
    spans
}

/// The lines of a paragraph as its author broke them, without the breaks. Those
/// inside of an element don't count, since it would be torn apart.
fn hard_lines<'n, 'a>(nodes: &'n [&'a AstNode<'a>]) -> Vec<&'n [&'a AstNode<'a>]> {
    let mut depth = 0_usize;
    let is_break = |node: &&'a AstNode<'a>| match &node.data.borrow().value {
        NodeValue::LineBreak => depth == 0,
        NodeValue::HtmlInline(tag) => {
            if is_opening_html_tag(tag) {
                depth += 1;
            } else if is_closing_html_tag(tag) {
                depth = depth.saturating_sub(1);
            }
            depth == 0 && !is_closing_html_tag(tag) && tag_name(tag.trim()) == "br"
        }
        _ => false,
    };
    nodes.split(is_break).collect()
}

/// Without the space at both ends.
fn trimmed<'n, 'a>(mut nodes: &'n [&'a AstNode<'a>]) -> &'n [&'a AstNode<'a>] {
    let is_space = |node: &AstNode<'a>| match &node.data.borrow().value {
        NodeValue::Text(text) => text.trim().is_empty(),
        NodeValue::SoftBreak | NodeValue::LineBreak => true,
        _ => false,
    };
    while let [first, rest @ ..] = nodes
        && is_space(first)
    {
        nodes = rest;
    }
    while let [rest @ .., last] = nodes
        && is_space(last)
    {
        nodes = rest;
    }
    nodes
}

/// The paragraph's HTML when it holds nothing except tags and the space
/// between them.
fn only_html<'a>(nodes: &[&'a AstNode<'a>]) -> Option<String> {
    let mut html = String::new();
    let mut any = false;
    for node in nodes {
        match &node.data.borrow().value {
            NodeValue::HtmlInline(tag) => {
                any = true;
                html.push_str(tag);
            }
            NodeValue::Text(text) if text.trim().is_empty() => html.push_str(text),
            NodeValue::SoftBreak => html.push('\n'),
            _ => return None,
        }
    }
    any.then_some(html)
}

/// Elements that show something even with no text in them, so skipping one
/// loses content. An empty `<a id="x"></a>` or a stray `</div>` loses nothing.
fn has_own_content(tag: &str) -> bool {
    matches!(
        tag,
        "audio" | "canvas" | "embed" | "iframe" | "input" | "math" | "object" | "svg" | "video"
    )
}

fn flatten_inline_blocks(blocks: &[Block], out: &mut Vec<Span>) {
    for block in blocks {
        match block {
            Block::Paragraph(spans) | Block::Heading { spans, .. } => {
                if !out.is_empty() {
                    out.push(Span::body(" "));
                }
                out.extend(spans.iter().cloned());
            }
            Block::Center(inner) | Block::Quote(inner) => flatten_inline_blocks(inner, out),
            Block::Details { summary, .. } => out.extend(summary.iter().cloned()),
            _ => {}
        }
    }
}

/// Whether `s` opens an element that runs until a closing tag. `<br>` and
/// `<img>` stand alone, with or without the slash.
fn is_opening_html_tag(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.starts_with('<')
        && !trimmed.starts_with("</")
        && !trimmed.ends_with("/>")
        && !trimmed.starts_with("<!--")
        && trimmed.contains('>')
        && !matches!(
            tag_name(trimmed).as_str(),
            "br" | "embed" | "hr" | "img" | "input" | "source" | "track" | "wbr"
        )
}

fn is_closing_html_tag(s: &str) -> bool {
    s.trim().starts_with("</")
}

fn tag_name(html: &str) -> String {
    html.trim_start_matches(['<', '/'])
        .split(|ch: char| ch == '>' || ch == '/' || ch.is_whitespace())
        .next()
        .unwrap_or(html)
        .to_ascii_lowercase()
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", "\u{00a0}")
}

// ─── Field-stack detection (port of the Typst emitter heuristic) ─────

fn field_stack<'a>(children: &[&'a AstNode<'a>]) -> Option<Vec<Vec<&'a AstNode<'a>>>> {
    let mut lines: Vec<Vec<&'a AstNode<'a>>> = Vec::new();
    let mut current: Vec<&'a AstNode<'a>> = Vec::new();
    let mut saw_break = false;

    for &child in children {
        if matches!(&child.data.borrow().value, NodeValue::SoftBreak) {
            saw_break = true;
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(child);
        }
    }
    lines.push(current);

    if !saw_break {
        return None;
    }

    let nonblank: Vec<Vec<&'a AstNode<'a>>> =
        lines.into_iter().filter(|l| !line_is_blank(l)).collect();
    let first = nonblank.first()?;
    if !line_starts_with_label(first) {
        return None;
    }
    let labels = nonblank
        .iter()
        .filter(|l| line_starts_with_label(l))
        .count();
    if labels < 2 {
        return None;
    }
    Some(nonblank)
}

fn line_is_blank<'a>(line: &[&'a AstNode<'a>]) -> bool {
    line.iter().all(|n| match &n.data.borrow().value {
        NodeValue::Text(t) => t.trim().is_empty(),
        _ => false,
    })
}

fn line_starts_with_label<'a>(line: &[&'a AstNode<'a>]) -> bool {
    let Some(first) = line.iter().find(|n| match &n.data.borrow().value {
        NodeValue::Text(t) => !t.trim().is_empty(),
        _ => true,
    }) else {
        return false;
    };
    if !matches!(&first.data.borrow().value, NodeValue::Strong(_)) {
        return false;
    }
    let mut label = String::new();
    collect_text(first, &mut label);
    let label = label.trim();
    label.ends_with(':') && label.len() <= 40
}

impl LinkTarget {
    fn from_url(url: &str) -> Self {
        if let Some(anchor) = url.strip_prefix('#') {
            LinkTarget::Anchor(anchor.to_string())
        } else {
            LinkTarget::Url(url.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use comrak::Arena;
    use url::Url;

    use super::*;

    #[test]
    fn remote_origin_resolves_images_and_links() {
        let arena = Arena::new();
        let root = crate::render::markdown::parse(
            &arena,
            "![logo](assets/logo.png)\n\n[guide](docs/guide.md#intro)\n\n[in-page](#usage)",
        );
        let origin = DocumentOrigin::remote(
            Url::parse("https://raw.githubusercontent.com/o/r/HEAD/README.md").expect("url"),
        );
        let mut warnings = WarningCollector::new();

        let doc = walk_with_origin(root, &mut warnings, Some(&origin));

        assert!(matches!(
            &doc.blocks[0],
            Block::Image { src, .. }
                if src == "https://raw.githubusercontent.com/o/r/HEAD/assets/logo.png"
        ));
        assert!(matches!(
            &doc.links[0],
            LinkTarget::Url(url)
                if url == "https://raw.githubusercontent.com/o/r/HEAD/docs/guide.md#intro"
        ));
        assert!(matches!(&doc.links[1], LinkTarget::Anchor(anchor) if anchor == "usage"));
        assert_eq!(doc.origin, Some(origin));
    }

    #[test]
    fn wikilinks_resolve_to_markdown_targets() {
        let arena = Arena::new();
        let root = crate::render::markdown::parse(&arena, "[[Guide]] and [[Docs/Intro#top]]");
        let mut warnings = WarningCollector::new();

        let doc = walk(root, &mut warnings);

        assert!(matches!(&doc.links[0], LinkTarget::Url(url) if url == "Guide.md"));
        assert!(matches!(&doc.links[1], LinkTarget::Url(url) if url == "Docs/Intro.md#top"));
    }

    #[test]
    fn inline_html_anchors_render_as_links() {
        let arena = Arena::new();
        let root = crate::render::markdown::parse(
            &arena,
            r#"A <a href="https://example.com">site</a> link."#,
        );
        let mut warnings = WarningCollector::new();

        let doc = walk(root, &mut warnings);

        assert!(warnings.is_empty());
        assert!(matches!(&doc.links[0], LinkTarget::Url(url) if url == "https://example.com"));
        let Block::Paragraph(spans) = &doc.blocks[0] else {
            panic!("expected paragraph");
        };
        let span = spans
            .iter()
            .find(|span| span.text == "site")
            .expect("linked span");
        assert_eq!(span.link, Some(0));
    }

    #[test]
    fn html_names_places_that_links_reach() {
        let source = "one <b id=\"b\">x</b>\n\n<a name=\"alone\"></a>\n\n# Title\n\n\
                      - item\n- <a id=\"item\"></a>item\n\n<div id=\"div\">\n\ntext\n\n</div>\n\n\
                      <details id=\"fold\">\n<summary>s</summary>\n\n<a id=\"folded\"></a>\n\ntext\n\n\
                      </details>\n<a id=\"after\"></a>\n\nlast\n\n<a id=\"end\"></a>\n";
        let arena = Arena::new();
        let root = crate::render::markdown::parse(&arena, source);
        let doc = walk(root, &mut WarningCollector::new());

        assert_eq!(doc.blocks.len(), 6, "{:?}", doc.blocks);
        for (name, block) in [
            ("b", 0),
            ("alone", 1),
            ("title", 1),
            ("item", 2),
            ("div", 3),
            ("fold", 4),
            ("folded", 4),
            ("after", 5),
            ("end", 5),
        ] {
            assert_eq!(doc.anchor_block(name), Some(block), "{name}");
        }
        assert_eq!(doc.anchor_block("gone"), None);
    }

    #[test]
    fn csv_fences_lower_to_tables() {
        let arena = Arena::new();
        let root =
            crate::render::markdown::parse(&arena, "```csv\nname,count\nalpha,1\nbeta,2\n```\n");
        let mut warnings = WarningCollector::new();

        let doc = walk(root, &mut warnings);

        let Some(Block::Table(table)) = doc.blocks.first() else {
            panic!("expected csv table: {:?}", doc.blocks);
        };
        assert_eq!(table.header[0][0].text, "name");
        assert_eq!(table.rows[1][1][0].text, "2");
    }

    fn walked(source: &str) -> (RenderedDoc, usize) {
        let arena = Arena::new();
        let root = crate::render::markdown::parse(&arena, source);
        let mut warnings = WarningCollector::new();
        let doc = walk(root, &mut warnings);
        (doc, warnings.warnings().len())
    }

    #[test]
    fn a_break_tag_splits_the_line_whatever_follows_it() {
        for source in ["p<br>q", "p<br/>**q**", "p<br>**q**", "p<BR >*q*"] {
            let (doc, warnings) = walked(source);
            let Block::Paragraph(spans) = &doc.blocks[0] else {
                panic!("expected paragraph");
            };
            assert_eq!(spans_to_text(spans), "p\nq", "{source}");
            assert_eq!(warnings, 0, "{source}");
        }
    }

    #[test]
    fn an_html_image_inside_text_shows_its_alt() {
        let (doc, warnings) = walked(r#"see <img src="a.png" alt="the map"> **here**"#);
        let Block::Paragraph(spans) = &doc.blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(spans_to_text(spans), "see [the map] here");
        assert_eq!(warnings, 0);
    }

    #[test]
    fn a_linked_picture_on_its_own_is_a_picture() {
        for source in [
            "[![shot](a.png)](https://x.dev)",
            r#"<a href="https://x.dev"><img src="a.png" alt="shot"></a>"#,
        ] {
            let (doc, _) = walked(source);
            assert!(
                matches!(&doc.blocks[0], Block::Image { src, alt, .. } if src == "a.png" && alt.text == "shot"),
                "{source}: {:?}",
                doc.blocks
            );
        }
        let (badge, _) = walked("[![build](https://ci.dev/badge.svg)](https://ci.dev)");
        assert!(matches!(badge.blocks[0], Block::Paragraph(_)));
    }

    #[test]
    fn a_picture_with_a_caption_below_is_a_picture() {
        for source in [
            r#"<a href="https://x.dev"><img src="a.png" alt="shot"></a><br>
<sub>words</sub>"#,
            "![shot](a.png)  \n*words*",
            "[![shot](a.png)](https://x.dev)\\\nwords",
            r#"<img src="a.png" alt="shot"><br/>words"#,
        ] {
            let (doc, _) = walked(source);
            let [Block::Image { src, alt, .. }, Block::Paragraph(spans)] = &doc.blocks[..] else {
                panic!("{source}: {:?}", doc.blocks);
            };
            assert_eq!((src.as_str(), alt.text.as_str()), ("a.png", "shot"));
            assert_eq!(spans_to_text(spans).trim(), "words");
        }
        let (doc, _) = walked("one<br>two<br>![shot](a.png)<br>three<br>four");
        let texts: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph(spans) => Some(spans_to_text(spans)),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["one\ntwo", "three\nfour"]);
        for source in [
            "![build](https://ci.dev/badge.svg)<br>words",
            "see ![shot](a.png)<br>words",
            r#"<b>words<br><img src="a.png" alt="shot"></b>"#,
        ] {
            let (doc, _) = walked(source);
            assert!(matches!(&doc.blocks[..], [Block::Paragraph(_)]), "{source}");
        }
    }

    #[test]
    fn only_tags_with_content_of_their_own_warn() {
        assert_eq!(walked(r#"x <a id="here"></a> y"#).1, 0);
        assert_eq!(walked("a <kbd>**b**</kbd> c").1, 0);
        assert_eq!(walked(r#"x <video src="a.mp4"></video> y"#).1, 1);
    }

    fn table_in(markdown: &str) -> super::super::model::TableBlock {
        let arena = Arena::new();
        let root = crate::render::markdown::parse(&arena, markdown);
        let doc = walk_with_origin(root, &mut WarningCollector::new(), None);
        let table = doc.blocks.into_iter().find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        });
        table.expect("a table")
    }

    #[test]
    fn a_picture_in_a_cell_can_have_a_link_and_a_caption() {
        let table = table_in(
            "| a |\n|---|\n| <a href=\"https://x.io\"><img src=\"p.png\"></a><br>Caption |\n",
        );
        let picture = &table.pictures[&(1, 0)];
        assert_eq!(picture.src, "p.png");
        assert!(picture.link.is_some());
        assert_eq!(spans_to_text(&picture.caption), "Caption");
    }

    /// The time doubled with every level once, so this would never end.
    #[test]
    fn a_picture_deep_in_tables_takes_no_time() {
        let open = "<table><tr><td>".repeat(60);
        let close = "</td></tr></table>".repeat(60);
        let html = format!("{open}<img src=\"p.png\">{close}");
        table_in(&format!("| a |\n|---|\n| {html} |\n"));
        table_in(&format!("{html}\n"));
    }
}
