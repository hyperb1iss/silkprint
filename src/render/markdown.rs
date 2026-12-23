use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use comrak::Options;
use comrak::nodes::{AstNode, ListType, NodeValue, TableAlignment};
use typst::syntax::is_ident;

use crate::theme::ResolvedTheme;
use crate::warnings::{SilkprintWarning, WarningCollector};

use super::anchors::Labels;
use super::escape::{
    escape_typst_content, escape_typst_string, typst_inline_code, typst_link_target,
};
use super::html::Around;
use super::html::open::Centering;
use super::image::PreparedImages;
use super::mermaid::Diagrams;
use super::semantics::{code_fence_language, is_known_code_fence_language, wikilink_target};
use super::typst::{Fonts, check_snippet};

/// Configure comrak with all extensions enabled per SPEC Section 8.2.
pub fn comrak_options() -> Options<'static> {
    let mut options = Options::default();

    // Core extensions
    options.extension.strikethrough = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.superscript = true;
    // `subscript` stays off: `mark_subscripts` derives it from strikethrough.
    options.extension.footnotes = true;
    options.extension.description_lists = true;
    options.extension.highlight = true;
    options.extension.underline = true;

    // Math, front matter, alerts
    options.extension.math_dollars = true;
    options.extension.front_matter_delimiter = Some("---".to_owned());
    options.extension.alerts = true;

    // Emoji and wikilinks
    options.extension.shortcodes = true;
    options.extension.wikilinks_title_after_pipe = true;

    options
}

/// Normalize SilkPrint-specific markdown quirks before handing content to Comrak.
///
/// Standalone Typst-style display equations written as `$ ... $` on their own
/// lines are promoted to `$$ ... $$` so Comrak parses them as math blocks
/// instead of regular paragraphs with escaped dollar signs.
fn normalize_markdown(input: &str) -> String {
    let lines: Vec<_> = input.lines().collect();
    let has_trailing_newline = input.ends_with('\n');
    let mut normalized = Vec::with_capacity(lines.len());
    let mut open_fence: Option<Fence> = None;
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];
        let trimmed_start = line.trim_start();

        if let Some(open) = &open_fence {
            if open.is_closed_by(trimmed_start) {
                open_fence = None;
            }
            normalized.push(line.to_string());
            index += 1;
            continue;
        }

        open_fence = Fence::opening(trimmed_start);
        if open_fence.is_some() || line.trim().is_empty() {
            normalized.push(line.to_string());
            index += 1;
            continue;
        }

        let start = index;
        while index < lines.len() {
            let current = lines[index];
            if current.trim().is_empty() {
                break;
            }
            if Fence::opening(current.trim_start()).is_some() {
                break;
            }
            index += 1;
        }

        let block = &lines[start..index];
        if should_promote_display_math_block(block) {
            normalized.extend(promote_display_math_block(block));
        } else {
            normalized.extend(block.iter().map(|line| (*line).to_string()));
        }
    }

    let mut output = normalized.join("\n");
    if has_trailing_newline {
        output.push('\n');
    }
    output
}

/// An open code fence, which only a run at least as long can close.
struct Fence {
    marker: char,
    length: usize,
}

impl Fence {
    fn opening(line: &str) -> Option<Self> {
        let marker = line.chars().next().filter(|ch| matches!(ch, '`' | '~'))?;
        let info = line.trim_start_matches(marker);
        let length = line.len() - info.len();
        (length >= 3 && !(marker == '`' && info.contains('`'))).then_some(Self { marker, length })
    }

    fn is_closed_by(&self, line: &str) -> bool {
        let rest = line.trim_start_matches(self.marker);
        line.len() - rest.len() >= self.length && rest.trim().is_empty()
    }
}

fn should_promote_display_math_block(lines: &[&str]) -> bool {
    let Some(first) = lines.first() else {
        return false;
    };
    let Some(last) = lines.last() else {
        return false;
    };

    let first = first.trim_start();
    let last = last.trim_end();

    if !first.starts_with('$') || !last.ends_with('$') {
        return false;
    }

    if first.starts_with("$$") || last.ends_with("$$") {
        return false;
    }

    let dollar_count = lines
        .iter()
        .map(|line| line.matches('$').count())
        .sum::<usize>();
    dollar_count == 2
}

fn promote_display_math_block(lines: &[&str]) -> Vec<String> {
    let mut promoted = lines
        .iter()
        .map(|line| (*line).to_string())
        .collect::<Vec<_>>();

    let first_idx = promoted[0]
        .find('$')
        .expect("display math block should start with '$'");
    promoted[0].replace_range(first_idx..=first_idx, "$$");

    let last_line = promoted.len() - 1;
    let last_idx = promoted[last_line]
        .rfind('$')
        .expect("display math block should end with '$'");
    promoted[last_line].replace_range(last_idx..=last_idx, "$$");

    promoted
}

/// Parse markdown into a comrak AST, with every formula in Typst syntax.
pub fn parse<'a>(arena: &'a comrak::Arena<'a>, input: &str) -> &'a AstNode<'a> {
    let root = parse_as_written(arena, input);
    super::latex::normalize_math(root);
    root
}

/// Parse markdown into a comrak AST, leaving formulas in the author's syntax.
pub fn parse_as_written<'a>(arena: &'a comrak::Arena<'a>, input: &str) -> &'a AstNode<'a> {
    let mut options = comrak_options();
    // Comrak takes everything between two lines of dashes for front matter.
    if !super::frontmatter::is_present(input) {
        options.extension.front_matter_delimiter = None;
    }
    let normalized = normalize_markdown(input);
    let root = comrak::parse_document(arena, &normalized, &options);
    mark_subscripts(root);
    keep_shell_variables(root);
    root
}

/// Put back the dollars of a formula that ends right before a letter, like the
/// one comrak sees in `$HOME/bin:$PATH`. GitHub doesn't take those for math.
fn keep_shell_variables<'a>(root: &'a AstNode<'a>) {
    for node in root.descendants() {
        let runs_on = node.next_sibling().is_some_and(|next| {
            let value = &next.data.borrow().value;
            matches!(value, NodeValue::Text(text) if text.starts_with(char::is_alphanumeric))
        });
        let value = &mut node.data.borrow_mut().value;
        if let NodeValue::Math(math) = value
            && math.dollar_math
            && !math.display_math
            && runs_on
        {
            *value = NodeValue::Text(format!("${}$", math.literal).into());
        }
    }
}

/// Turn single-tilde strikethroughs (`H~2~O`) into subscripts.
///
/// Comrak's own subscript extension ignores punctuation when it pairs tildes,
/// so "~5 ms (~9 ms peak)" becomes one long subscript. Strikethrough pairs them
/// by the GFM rules, which leave an "approximately" tilde alone.
fn mark_subscripts<'a>(root: &'a AstNode<'a>) {
    for node in root.descendants() {
        let is_subscript = {
            let data = node.data.borrow();
            let (start, end) = (data.sourcepos.start.column, data.sourcepos.end.column);
            // An escaped character starts after its backslash, so the opening
            // side alone can look one wider than it is.
            let opens = |child: &AstNode<'a>| child.data.borrow().sourcepos.start.column;
            let closes = |child: &AstNode<'a>| child.data.borrow().sourcepos.end.column;
            matches!(data.value, NodeValue::Strikethrough(_))
                && (node
                    .first_child()
                    .is_some_and(|first| opens(first) == start + 1)
                    || node
                        .last_child()
                        .is_some_and(|last| closes(last) + 1 == end))
        };
        if is_subscript {
            node.data.borrow_mut().value = NodeValue::Subscript;
        }
    }
}

/// Walk a comrak AST and emit Typst markup.
///
/// Traverses every node in the tree, converting each to valid Typst syntax.
/// Footnote definitions are collected during traversal and inlined at their
/// reference sites via `#footnote[...]`.
///
/// Mermaid code blocks become image references to virtual SVG files, returned
/// alongside the markup as a map from virtual path to SVG bytes.
pub fn emit_typst<'a>(
    root: &'a AstNode<'a>,
    theme: &ResolvedTheme,
    images: &'a PreparedImages,
    fonts: &Fonts,
    warnings: &mut WarningCollector,
) -> (String, HashMap<String, Vec<u8>>) {
    let mut diagrams = Diagrams::new(theme);

    // First pass: collect footnote definitions by name so we can inline them
    // at the reference site (Typst's #footnote[...] model).
    let labels = Labels::collect(root);
    let footnotes =
        collect_footnote_definitions(root, images, fonts, &labels, &mut diagrams, warnings);

    let mut ctx = EmitContext {
        out: String::with_capacity(8192),
        indent: 0,
        nesting: 0,
        footnotes: &footnotes,
        labels: &labels,
        table_alignments: Vec::new(),
        table_cell_index: 0,
        in_table_header: false,
        in_tight_list: false,
        images,
        fonts,
        diagrams: &mut diagrams,
        warnings,
    };

    emit_node(root, &mut ctx);

    let content = ctx.out;
    (content, diagrams.into_svgs())
}

// ═══════════════════════════════════════════════════════════════════
// Emitter context & recursive walker
// ═══════════════════════════════════════════════════════════════════

/// How much nesting is spent on Markdown before the rest is set as plain text.
///
/// Typst gives up on a document past 64 nested show rules. What each element
/// uses up is in [`ExtractedNode::nesting`]. HTML inside it can take another
/// 24, and the remainder is for the likes of a code block at the bottom.
const MAX_NESTING: usize = 32;

/// Mutable state carried through the recursive tree walk.
struct EmitContext<'w> {
    out: String,
    indent: usize,
    nesting: usize,
    footnotes: &'w HashMap<String, String>,
    labels: &'w Labels,
    table_alignments: Vec<TableAlignment>,
    table_cell_index: usize,
    in_table_header: bool,
    in_tight_list: bool,
    images: &'w PreparedImages,
    fonts: &'w Fonts,
    diagrams: &'w mut Diagrams,
    warnings: &'w mut WarningCollector,
}

impl<'w> EmitContext<'w> {
    fn around(&self) -> Around<'w> {
        Around {
            images: self.images,
            labels: self.labels,
        }
    }

    fn push(&mut self, s: &str) {
        self.out.push_str(s);
    }

    fn newline(&mut self) {
        self.out.push('\n');
    }
}

/// Extract data we need from a node, cloning what's necessary to avoid
/// holding the `RefCell` borrow across child traversal.
///
/// This enum mirrors `NodeValue` but owns all the data it needs so we can
/// drop the `Ref` immediately after extraction.
enum ExtractedNode {
    Document,
    FrontMatter,
    Paragraph,
    Heading {
        level: u8,
    },
    ThematicBreak,
    Text(String),
    SoftBreak,
    LineBreak,
    Strong,
    Emph,
    Strikethrough,
    Underline,
    Superscript,
    Subscript,
    Highlight,
    Code {
        literal: String,
    },
    Link {
        url: String,
    },
    Image {
        url: String,
        title: String,
    },
    WikiLink {
        url: String,
    },
    BlockQuote,
    MultilineBlockQuote,
    List {
        is_ordered: bool,
        tight: bool,
        start: usize,
    },
    Item {
        number: Option<usize>,
    },
    TaskItem {
        checked: bool,
    },
    CodeBlock {
        info: String,
        literal: String,
    },
    HtmlBlock {
        literal: String,
    },
    HtmlInline(String),
    Table {
        alignments: Vec<TableAlignment>,
        num_columns: usize,
    },
    TableRow {
        is_header: bool,
    },
    TableCell,
    FootnoteDefinition,
    FootnoteReference {
        name: String,
    },
    Math {
        literal: String,
        display: bool,
    },
    Alert {
        kind: &'static str,
        /// What the document calls it, if not by its kind.
        title: Option<String>,
    },
    DescriptionList,
    DescriptionItem,
    DescriptionTerm,
    DescriptionDetails,
    ShortCode {
        emoji: String,
    },
    Escaped,
    EscapedTag,
    SpoileredText,
    Subtext,
    Raw(String),
    Unsupported {
        kind: &'static str,
    },
}

impl ExtractedNode {
    /// Show rules Typst has open at once inside this element.
    fn nesting(&self) -> usize {
        match self {
            Self::DescriptionList => 4,
            Self::BlockQuote
            | Self::MultilineBlockQuote
            | Self::List { .. }
            | Self::Alert { .. }
            | Self::Table { .. }
            | Self::Heading { .. } => 2,
            Self::Strong
            | Self::Emph
            | Self::Strikethrough
            | Self::Underline
            | Self::Superscript
            | Self::Subscript
            | Self::Highlight
            | Self::Link { .. }
            | Self::WikiLink { .. }
            | Self::Escaped
            | Self::EscapedTag
            | Self::SpoileredText
            | Self::Subtext
            | Self::Unsupported { .. } => 1,
            _ => 0,
        }
    }
}

/// Extract all needed data from a node value, cloning strings so we can
/// drop the `Ref<Ast>` borrow immediately.
#[allow(clippy::too_many_lines)]
fn extract_node(node: &AstNode<'_>) -> ExtractedNode {
    let data = node.data.borrow();
    match &data.value {
        NodeValue::Document => ExtractedNode::Document,
        NodeValue::FrontMatter(_) => ExtractedNode::FrontMatter,
        NodeValue::Paragraph => ExtractedNode::Paragraph,
        NodeValue::Heading(h) => ExtractedNode::Heading { level: h.level },
        NodeValue::ThematicBreak(_) => ExtractedNode::ThematicBreak,
        NodeValue::Text(t) => ExtractedNode::Text(t.to_string()),
        NodeValue::SoftBreak => ExtractedNode::SoftBreak,
        NodeValue::LineBreak => ExtractedNode::LineBreak,
        NodeValue::Strong(_) => ExtractedNode::Strong,
        NodeValue::Emph(_) => ExtractedNode::Emph,
        NodeValue::Strikethrough(_) => ExtractedNode::Strikethrough,
        NodeValue::Underline => ExtractedNode::Underline,
        NodeValue::Superscript => ExtractedNode::Superscript,
        NodeValue::Subscript => ExtractedNode::Subscript,
        NodeValue::Highlight => ExtractedNode::Highlight,
        NodeValue::Code(c) => ExtractedNode::Code {
            literal: c.literal.clone(),
        },
        NodeValue::Link(l) => ExtractedNode::Link { url: l.url.clone() },
        NodeValue::Image(l) => ExtractedNode::Image {
            url: l.url.clone(),
            title: l.title.clone(),
        },
        NodeValue::WikiLink(w) => ExtractedNode::WikiLink { url: w.url.clone() },
        NodeValue::BlockQuote => ExtractedNode::BlockQuote,
        NodeValue::MultilineBlockQuote(_) => ExtractedNode::MultilineBlockQuote,
        NodeValue::List(list) => ExtractedNode::List {
            is_ordered: list.list_type == ListType::Ordered,
            tight: list.tight,
            start: list.start,
        },
        NodeValue::Item(list) => ExtractedNode::Item {
            number: (list.list_type == ListType::Ordered).then_some(list.start),
        },
        NodeValue::TaskItem(t) => ExtractedNode::TaskItem {
            checked: t.symbol.is_some(),
        },
        NodeValue::CodeBlock(cb) => ExtractedNode::CodeBlock {
            info: cb.info.clone(),
            literal: cb.literal.clone(),
        },
        NodeValue::HtmlBlock(h) => ExtractedNode::HtmlBlock {
            literal: h.literal.clone(),
        },
        NodeValue::HtmlInline(h) => ExtractedNode::HtmlInline(h.clone()),
        NodeValue::Table(t) => ExtractedNode::Table {
            alignments: t.alignments.clone(),
            num_columns: t.num_columns,
        },
        NodeValue::TableRow(row) => ExtractedNode::TableRow {
            is_header: row.header,
        },
        NodeValue::TableCell => ExtractedNode::TableCell,
        NodeValue::FootnoteDefinition(_) => ExtractedNode::FootnoteDefinition,
        NodeValue::FootnoteReference(f) => ExtractedNode::FootnoteReference {
            name: f.name.clone(),
        },
        NodeValue::Math(m) => ExtractedNode::Math {
            literal: m.literal.clone(),
            display: m.display_math,
        },
        NodeValue::Alert(a) => {
            use comrak::nodes::AlertType;
            let kind = match a.alert_type {
                AlertType::Tip => "tip",
                AlertType::Important => "important",
                AlertType::Warning => "warning",
                AlertType::Caution => "caution",
                // Note, and any kind comrak adds later.
                _ => "note",
            };
            let title = a.title.clone();
            ExtractedNode::Alert { kind, title }
        }
        NodeValue::DescriptionList => ExtractedNode::DescriptionList,
        NodeValue::DescriptionItem(_) => ExtractedNode::DescriptionItem,
        NodeValue::DescriptionTerm => ExtractedNode::DescriptionTerm,
        NodeValue::DescriptionDetails => ExtractedNode::DescriptionDetails,
        NodeValue::ShortCode(s) => ExtractedNode::ShortCode {
            emoji: s.emoji.clone(),
        },
        NodeValue::Escaped => ExtractedNode::Escaped,
        NodeValue::EscapedTag(_) => ExtractedNode::EscapedTag,
        NodeValue::SpoileredText => ExtractedNode::SpoileredText,
        NodeValue::Subtext => ExtractedNode::Subtext,
        NodeValue::Raw(r) => ExtractedNode::Raw(r.clone()),
        // `NodeValue` is non-exhaustive; the rest need extensions we leave off.
        other => ExtractedNode::Unsupported {
            kind: other.xml_node_name(),
        },
    }
}

/// Emit a single AST node and all its children, or only their text once they
/// are nested too deeply.
fn emit_node<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>) {
    // Extract all data we need and drop the borrow immediately.
    let extracted = extract_node(node);
    let nesting = extracted.nesting();
    if ctx.nesting + nesting > MAX_NESTING {
        let text = escape_typst_content(&plain_text(node));
        if node.data.borrow().value.block() {
            let _ = write!(ctx.out, "\n{text}\n");
        } else {
            ctx.push(&text);
        }
        ctx.warnings.push(SilkprintWarning::NestedTooDeeply);
        return;
    }
    ctx.nesting += nesting;
    emit_extracted(node, extracted, ctx);
    ctx.nesting -= nesting;
}

/// Emit a block of the document, in the middle of the page where a `<div>`
/// that is still open says so. Lists and code stay as they are, because their
/// lines belong together.
fn emit_block<'a>(node: &'a AstNode<'a>, centering: &mut Centering, ctx: &mut EmitContext<'_>) {
    if let ExtractedNode::HtmlBlock { literal } = extract_node(node) {
        for (html, is_centered) in centering.of_html(&literal) {
            let typst = super::html::emit_html_block(html, &ctx.around(), ctx.warnings);
            if is_centered && !typst.trim().is_empty() {
                let _ = write!(ctx.out, "\n#align(center)[{typst}]\n");
            } else {
                ctx.push(&typst);
            }
        }
        return;
    }
    let can_center = matches!(
        node.data.borrow().value,
        NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::Table(_)
    );
    let is_centered = centering.of_markdown() && can_center;
    if is_centered {
        ctx.push("\n#align(center)[");
    }
    emit_node(node, ctx);
    if is_centered {
        ctx.push("]\n");
    }
    if centering.is_on() {
        centering.close_from_within(&html_within(node));
    }
}

/// All the HTML inside a Markdown block.
pub(super) fn html_within<'a>(node: &'a AstNode<'a>) -> String {
    let mut out = String::new();
    for node in node.descendants() {
        match &node.data.borrow().value {
            NodeValue::HtmlInline(html) => out.push_str(html),
            NodeValue::HtmlBlock(html) => out.push_str(&html.literal),
            _ => {}
        }
    }
    out
}

#[allow(clippy::too_many_lines, clippy::cognitive_complexity)]
fn emit_extracted<'a>(node: &'a AstNode<'a>, extracted: ExtractedNode, ctx: &mut EmitContext<'_>) {
    match extracted {
        // ─── Front matter (already extracted, skip) / footnote def ──
        ExtractedNode::FrontMatter | ExtractedNode::FootnoteDefinition => {}

        ExtractedNode::Document => {
            let mut centering = Centering::default();
            for block in node.children() {
                let is_heading = matches!(block.data.borrow().value, NodeValue::Heading(_));
                if let Some(label) = ctx.labels.of(block).filter(|_| !is_heading) {
                    let _ = write!(ctx.out, "\n#metadata(none) <{label}>\n");
                }
                emit_block(block, &mut centering, ctx);
            }
        }

        // ─── Paragraph ───────────────────────────────────────────
        ExtractedNode::Paragraph => {
            if !ctx.in_tight_list {
                ctx.newline();
            }
            emit_paragraph_contents(node, ctx);
            if !ctx.in_tight_list {
                ctx.newline();
            }
        }

        // ─── Heading ─────────────────────────────────────────────
        ExtractedNode::Heading { level } => {
            ctx.newline();
            for _ in 0..level {
                ctx.push("=");
            }
            ctx.push(" ");
            emit_children(node, ctx);
            if let Some(label) = ctx.labels.of(node) {
                let _ = write!(ctx.out, " <{label}>");
            }
            ctx.newline();
        }

        // ─── Thematic break (horizontal rule) ────────────────────
        ExtractedNode::ThematicBreak => {
            ctx.newline();
            ctx.push("#silkprint-rule\n");
        }

        // ─── Text ────────────────────────────────────────────────
        ExtractedNode::Text(text) => {
            let escaped = escape_typst_content(&text);
            ctx.push(&escaped);
        }

        // ─── Soft break ──────────────────────────────────────────
        // A soft break (a plain newline inside a paragraph) always collapses
        // to a single newline, which Typst treats as whitespace. Hard breaks
        // from stacked-field paragraphs are handled inline by
        // `emit_paragraph_contents` instead of routing through this arm.
        ExtractedNode::SoftBreak => ctx.push(line_end(node)),

        // ─── Hard break ──────────────────────────────────────────
        ExtractedNode::LineBreak => {
            ctx.push(" #linebreak();");
            ctx.push(line_end(node));
        }

        // ─── Strong (bold) ───────────────────────────────────────
        ExtractedNode::Strong => emit_call(node, ctx, "strong"),

        // ─── Emphasis (italic) ───────────────────────────────────
        ExtractedNode::Emph => emit_call(node, ctx, "emph"),

        // ─── Strikethrough / spoilered text ────────────────────────
        ExtractedNode::Strikethrough | ExtractedNode::SpoileredText => {
            emit_call(node, ctx, "strike");
        }

        // ─── Underline ───────────────────────────────────────────
        ExtractedNode::Underline => emit_call(node, ctx, "underline"),

        // ─── Superscript ─────────────────────────────────────────
        ExtractedNode::Superscript => emit_call(node, ctx, "super"),

        // ─── Subscript / subtext ───────────────────────────────────
        ExtractedNode::Subscript | ExtractedNode::Subtext => emit_call(node, ctx, "sub"),

        // ─── Highlight / mark ────────────────────────────────────
        ExtractedNode::Highlight => emit_call(node, ctx, "highlight"),

        // ─── Inline code ─────────────────────────────────────────
        ExtractedNode::Code { literal } => {
            ctx.push(&typst_inline_code(&literal));
        }

        // ─── Link / wikilink ────────────────────────────────────────
        ExtractedNode::Link { url } => {
            emit_link(node, ctx, &url);
        }
        ExtractedNode::WikiLink { url } => {
            emit_link(node, ctx, &wikilink_target(&url));
        }

        // ─── Image ───────────────────────────────────────────────
        ExtractedNode::Image { url, title } => {
            let mut alt_text = String::new();
            collect_text(node, &mut alt_text);

            let caption = if title.is_empty() { alt_text } else { title };

            let standalone = is_standalone_image(node);

            if let Some(typst_path) = ctx.images.typst_path(&url) {
                let escaped_path = escape_typst_string(typst_path);
                if standalone {
                    ctx.push("\n#figure(\n");
                    let _ = writeln!(ctx.out, "  image(\"{escaped_path}\"),");
                    if !caption.is_empty() {
                        let _ =
                            writeln!(ctx.out, "  caption: [{}],", escape_typst_content(&caption));
                    }
                    ctx.push(")\n");
                } else {
                    let _ = write!(ctx.out, "#box(image(\"{escaped_path}\", height: 1.1em));");
                }
            } else {
                let label = super::image::label(&caption, &url);
                emit_image_placeholder(ctx, &label, standalone);
            }
        }

        // ─── Block quote ─────────────────────────────────────────
        ExtractedNode::BlockQuote | ExtractedNode::MultilineBlockQuote => {
            ctx.newline();
            ctx.push("#quote(block: true)[\n");
            emit_children(node, ctx);
            ctx.push("]\n");
        }

        // ─── List ────────────────────────────────────────────────
        ExtractedNode::List {
            is_ordered,
            tight,
            start,
        } => {
            emit_list(node, ctx, is_ordered, tight, start);
        }

        // ─── Transparent containers (just emit children) ──────────
        ExtractedNode::Item { .. }
        | ExtractedNode::TaskItem { .. }
        | ExtractedNode::Escaped
        | ExtractedNode::EscapedTag
        | ExtractedNode::DescriptionItem
        | ExtractedNode::DescriptionTerm
        | ExtractedNode::DescriptionDetails => {
            emit_children(node, ctx);
        }

        // ─── Code block ──────────────────────────────────────────
        ExtractedNode::CodeBlock { info, literal } => {
            let lang = code_fence_language(&info);

            if lang == "math" {
                ctx.newline();
                emit_math(ctx, &literal, true);
                ctx.newline();
            } else if lang == "csv"
                && let Some(rows) = super::csv::parse_rows(&literal)
            {
                emit_csv_table(ctx, &rows);
            } else if lang == "mermaid"
                && let Some(vpath) = ctx.diagrams.render(&literal, ctx.fonts, ctx.warnings)
            {
                ctx.newline();
                let _ = writeln!(ctx.out, "#align(center)[#image(\"{vpath}\")]");
            } else {
                ctx.newline();
                emit_code_block(ctx, lang, &literal);
            }
        }

        // ─── HTML block → convert to Typst ──────────────────────
        ExtractedNode::HtmlBlock { literal } => {
            let typst = super::html::emit_html_block(&literal, &ctx.around(), ctx.warnings);
            ctx.push(&typst);
        }

        // ─── HTML inline → convert to Typst ─────────────────────
        ExtractedNode::HtmlInline(html) => {
            let typst = super::html::emit_html_inline(&html, &ctx.around(), ctx.warnings);
            ctx.push(&typst);
        }

        // ─── Table ───────────────────────────────────────────────
        ExtractedNode::Table {
            alignments,
            num_columns,
        } => {
            ctx.table_alignments.clone_from(&alignments);
            ctx.newline();

            // Detect empty header rows (GFM requires headers, but they may be blank)
            let empty_header = has_empty_header(node);

            let align_strs: Vec<&str> = alignments
                .iter()
                .map(|a| match a {
                    TableAlignment::Left => "left",
                    TableAlignment::Center => "center",
                    TableAlignment::Right => "right",
                    TableAlignment::None => "auto",
                })
                .collect();
            let align_list = align_strs.join(", ");

            let table = if empty_header {
                "#table"
            } else {
                "#silkprint-headed"
            };
            let _ = writeln!(
                ctx.out,
                "{table}(\n  columns: {num_columns},\n  align: ({align_list},),"
            );

            for child in node.children() {
                // Skip the empty header row entirely
                if empty_header {
                    let data = child.data.borrow();
                    if matches!(&data.value, NodeValue::TableRow(row) if row.header) {
                        continue;
                    }
                }
                emit_node(child, ctx);
            }

            ctx.push(")\n");
            ctx.table_alignments.clear();
        }

        // ─── Table row ───────────────────────────────────────────
        ExtractedNode::TableRow { is_header } => {
            ctx.in_table_header = is_header;
            ctx.table_cell_index = 0;
            ctx.push(if is_header { "  header: (\n" } else { "" });
            let start = ctx.out.len();
            for child in node.children() {
                emit_node(child, ctx);
            }
            if is_header {
                // Headers come back on every page the table is on. A note
                // would get a new number each time.
                let has_note = ctx.out[start..].contains("#footnote[");
                ctx.push("  ),\n");
                ctx.push(if has_note { "  repeats: false,\n" } else { "" });
            }
        }

        // ─── Table cell ──────────────────────────────────────────
        ExtractedNode::TableCell => {
            ctx.push("  [");
            emit_children(node, ctx);
            ctx.push("],\n");
            ctx.table_cell_index += 1;
        }

        // ─── Footnote reference ──────────────────────────────────
        ExtractedNode::FootnoteReference { name } => {
            if let Some(content) = ctx.footnotes.get(name.as_str()).cloned() {
                let _ = write!(ctx.out, "#footnote[{}];", content.trim());
            } else {
                let _ = write!(ctx.out, "#super[{}];", escape_typst_content(&name));
                ctx.warnings
                    .push(SilkprintWarning::FootnoteNotFound { name: name.clone() });
            }
        }

        // ─── Math ────────────────────────────────────────────────
        ExtractedNode::Math { literal, display } => {
            emit_math(ctx, &literal, display);
        }

        // ─── Alert (GitHub-style) ────────────────────────────────
        ExtractedNode::Alert { kind, title } => {
            let title = title.map_or_else(
                || "none".to_string(),
                |title| format!("[{}]", escape_typst_content(&title)),
            );
            let _ = writeln!(ctx.out, "\n#silkprint-alert(\"{kind}\", {title})[");
            emit_children(node, ctx);
            ctx.push("]\n");
        }

        // ─── Description list ────────────────────────────────────
        ExtractedNode::DescriptionList => {
            emit_description_list(node, ctx);
        }

        // ─── Emoji shortcode (resolved to unicode by comrak) ─────
        ExtractedNode::ShortCode { emoji } => {
            // Two of them are a plain `#` and `*` with a frame around it.
            ctx.push(&escape_typst_content(&emoji));
        }

        // ─── Raw output node (programmatic only) ─────────────────
        ExtractedNode::Raw(raw_str) => {
            ctx.push(&raw_str);
        }

        ExtractedNode::Unsupported { kind } => {
            tracing::warn!(
                kind,
                "unsupported Markdown node, emitting its children only"
            );
            emit_children(node, ctx);
        }
    }
}

/// Emit a formula, or its source when Typst can't set it.
fn emit_math(ctx: &mut EmitContext<'_>, formula: &str, display: bool) {
    let equation = super::math::equation(formula, display).and_then(|markup| {
        // Without fonts nothing can be set, so there is no telling yet.
        if !ctx.fonts.is_empty() {
            // The page around the formula leaves it less room to nest.
            let (open, close) = ("#strong[", "]");
            let depth = ctx.nesting;
            let nested = format!("{}{markup}{}", open.repeat(depth), close.repeat(depth));
            check_snippet(&nested, ctx.fonts, None)?;
        }
        Ok(markup)
    });
    match equation {
        Ok(markup) => ctx.push(&markup),
        Err(message) => {
            let formula = formula.trim();
            ctx.warnings.push(SilkprintWarning::MathUnsupported {
                formula: formula.split_whitespace().collect::<Vec<_>>().join(" "),
                message,
            });
            if display {
                ctx.newline();
                emit_code_block(ctx, "", formula);
            } else {
                // More likely `$HOME/bin:$PATH` than a formula.
                ctx.push(&escape_typst_content(&format!("${formula}$")));
            }
        }
    }
}

/// Emit a fenced code block.
fn emit_code_block(ctx: &mut EmitContext<'_>, lang: &str, literal: &str) {
    // Use enough backticks to avoid collision with content
    let fence = backtick_fence(literal);
    let content = literal.strip_suffix('\n').unwrap_or(literal);
    let content = super::tripwire::defuse(lang, content);
    if lang.is_empty() || is_ident(lang) {
        let _ = writeln!(ctx.out, "{fence}{lang}\n{content}\n{fence}");
    } else {
        // Typst reads only an identifier after the fence as the language and
        // takes the rest as code.
        let lang = escape_typst_string(lang);
        let _ = writeln!(
            ctx.out,
            "#[#set raw(lang: \"{lang}\")\n{fence}\n{content}\n{fence}]"
        );
    }
}

fn emit_link<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>, url: &str) {
    let target = ctx
        .labels
        .target(url)
        .map_or_else(|| typst_link_target(url), Ok);
    match target {
        // See the same for HTML: a link can't be tagged when something in it
        // splits the paragraph.
        Ok(target) if has_display_math(node) => {
            let _ = write!(ctx.out, "#link({target}, block[");
            emit_children(node, ctx);
            ctx.push("]);");
        }
        Ok(target) => emit_call(node, ctx, &format!("link({target})")),
        Err(message) => {
            let mut text = String::new();
            collect_text(node, &mut text);
            ctx.warnings.push(SilkprintWarning::LinkValidationFailed {
                target: text,
                message: message.to_string(),
            });
            emit_children(node, ctx);
        }
    }
}

fn has_display_math<'a>(node: &'a AstNode<'a>) -> bool {
    node.descendants().any(
        |child| matches!(&child.data.borrow().value, NodeValue::Math(math) if math.display_math),
    )
}

/// Emit a node's children as the content of a Typst function.
///
/// The semicolon ends the call. Without it, text like `(a)` or `.b` right
/// after the bracket would be parsed as more code. The shorthands `*` and `_`
/// are avoided because their meaning depends on the characters around them.
fn emit_call<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>, func: &str) {
    let _ = write!(ctx.out, "#{func}[");
    emit_children(node, ctx);
    ctx.push("];");
}

/// What a line break in the source becomes. In a Typst heading a newline would
/// push the rest of the title into the body.
fn line_end(node: &AstNode<'_>) -> &'static str {
    let in_heading = node
        .parent()
        .is_some_and(|parent| matches!(parent.data.borrow().value, NodeValue::Heading(_)));
    if in_heading { " " } else { "\n" }
}

/// Emit all children of a node, with inline HTML accumulation.
///
/// When an opening `HtmlInline` tag is encountered, adjacent `HtmlInline` and
/// `Text` siblings are accumulated until the tag stack balances. The combined
/// HTML fragment is then passed to `html::emit_html_inline` for conversion.
fn emit_children<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>) {
    let children: Vec<_> = node.children().collect();
    let mut i = 0;

    while i < children.len() {
        let extracted = extract_node(children[i]);

        // Check if this is an opening HTML inline tag (not a self-closing or entity)
        if let ExtractedNode::HtmlInline(ref html_str) = extracted
            && is_opening_html_tag(html_str)
        {
            // Accumulate siblings until tags balance
            let mut buf = html_str.clone();
            let mut depth: usize = 1;
            i += 1;

            while i < children.len() && depth > 0 {
                match extract_node(children[i]) {
                    ExtractedNode::HtmlInline(ref s) => {
                        buf.push_str(s);
                        if is_opening_html_tag(s) {
                            depth += 1;
                        } else if is_closing_html_tag(s) {
                            depth = depth.saturating_sub(1);
                        }
                        // Self-closing tags don't change depth
                    }
                    ExtractedNode::Text(ref t) => buf.push_str(&escape_html_text(t)),
                    _ => {
                        // Non-HTML/text node breaks accumulation
                        break;
                    }
                }
                i += 1;
            }

            let typst = super::html::emit_html_inline(&buf, &ctx.around(), ctx.warnings);
            ctx.push(&typst);
            continue;
        }

        emit_node(children[i], ctx);
        i += 1;
    }
}

/// Emit a paragraph body, preserving stacked metadata lines as hard breaks.
///
/// A "stacked field layout" is a run of `**Label:** value` lines that happens
/// to live in a single markdown paragraph (no blank lines between them). A
/// label line may wrap onto one or more continuation lines that don't start
/// with a label — those join the preceding field as a soft-wrapped run.
fn emit_paragraph_contents<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>) {
    let children: Vec<&'a AstNode<'a>> = node.children().collect();

    let Some(lines) = try_split_field_stack(&children) else {
        emit_children(node, ctx);
        return;
    };

    ctx.push("#block(width: 100%)[\n");
    // Field stacks look best left-aligned — the short label/value pairs
    // stretch horribly under justification.
    ctx.push("#set par(justify: false)\n");

    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            if line_starts_with_field_label(line) {
                ctx.push(" #linebreak();\n");
            } else {
                // Wrapped continuation of the previous label — emit a
                // single space so the tokens flow naturally.
                ctx.push(" ");
            }
        }
        for &child in line {
            emit_node(child, ctx);
        }
    }

    ctx.push("\n]");
}

/// If `children` represents a stacked field layout, return its physical
/// (soft-break-delimited) non-blank lines. Otherwise return `None`.
fn try_split_field_stack<'a>(children: &[&'a AstNode<'a>]) -> Option<Vec<Vec<&'a AstNode<'a>>>> {
    let mut lines: Vec<Vec<&'a AstNode<'a>>> = Vec::new();
    let mut current: Vec<&'a AstNode<'a>> = Vec::new();
    let mut saw_soft_break = false;

    for &child in children {
        if matches!(extract_node(child), ExtractedNode::SoftBreak) {
            saw_soft_break = true;
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(child);
        }
    }
    lines.push(current);

    if !saw_soft_break {
        return None;
    }

    let nonblank: Vec<Vec<&'a AstNode<'a>>> = lines
        .into_iter()
        .filter(|line| !line_is_blank(line))
        .collect();

    // First line must anchor the stack with a label, and we need at least
    // two labelled lines total — otherwise it's just a regular paragraph
    // that happens to start with a bolded lead-in.
    let first = nonblank.first()?;
    if !line_starts_with_field_label(first) {
        return None;
    }
    let label_lines = nonblank
        .iter()
        .filter(|line| line_starts_with_field_label(line))
        .count();
    if label_lines < 2 {
        return None;
    }

    Some(nonblank)
}

fn line_is_blank<'a>(line: &[&'a AstNode<'a>]) -> bool {
    line.iter().all(|node| match extract_node(node) {
        ExtractedNode::Text(text) => text.trim().is_empty(),
        _ => false,
    })
}

fn line_starts_with_field_label<'a>(line: &[&'a AstNode<'a>]) -> bool {
    let Some(first) = first_significant_line_node(line) else {
        return false;
    };

    if !matches!(extract_node(first), ExtractedNode::Strong) {
        return false;
    }

    let mut label = String::new();
    collect_text(first, &mut label);
    let label = label.trim();

    label.ends_with(':') && label.len() <= 40
}

fn first_significant_line_node<'a>(line: &[&'a AstNode<'a>]) -> Option<&'a AstNode<'a>> {
    line.iter().copied().find(|node| match extract_node(node) {
        ExtractedNode::Text(text) => !text.trim().is_empty(),
        _ => true,
    })
}

/// Check if a string looks like an opening HTML tag (e.g., `<strong>`).
fn is_opening_html_tag(s: &str) -> bool {
    s.starts_with('<')
        && !s.starts_with("</")
        && !s.ends_with("/>")
        && s.len() > 2
        && s.ends_with('>')
}

/// Check if a string looks like a closing HTML tag (e.g., `</strong>`).
fn is_closing_html_tag(s: &str) -> bool {
    s.starts_with("</") && s.ends_with('>')
}

/// Emit list item children, handling tight vs loose lists.
fn emit_list<'a>(
    node: &'a AstNode<'a>,
    ctx: &mut EmitContext<'_>,
    is_ordered: bool,
    tight: bool,
    start: usize,
) {
    ctx.newline();

    let task_only = node
        .children()
        .all(|child| matches!(extract_node(child), ExtractedNode::TaskItem { .. }));

    ctx.push(if is_ordered { "#enum(\n" } else { "#list(\n" });
    if is_ordered && start > 1 {
        let _ = writeln!(ctx.out, "  start: {start},");
    }
    if task_only && !is_ordered {
        ctx.push("  marker: [],\n");
    }
    if !tight {
        ctx.push("  tight: false,\n  spacing: silkprint-loose,\n");
    }

    let prev_tight = ctx.in_tight_list;
    ctx.in_tight_list = tight;

    for child in node.children() {
        match extract_node(child) {
            ExtractedNode::Item { number } => {
                let body = render_item_body(child, ctx);
                if body.is_empty() {
                    continue;
                }
                if is_ordered {
                    if let Some(number) = number {
                        let _ = writeln!(ctx.out, "  enum.item({number})[{body}],");
                    } else {
                        let _ = writeln!(ctx.out, "  [{body}],");
                    }
                } else {
                    let _ = writeln!(ctx.out, "  [{body}],");
                }
            }
            ExtractedNode::TaskItem { checked } => {
                let body = render_task_item_body(child, checked, ctx);
                if body.is_empty() {
                    continue;
                }
                let _ = writeln!(ctx.out, "  [{body}],");
            }
            _ => emit_node(child, ctx),
        }
    }

    ctx.in_tight_list = prev_tight;
    ctx.push(")\n");
}

fn render_item_body<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>) -> String {
    render_fragment(ctx, |ctx| emit_list_item_children(node, ctx))
}

fn render_task_item_body<'a>(
    node: &'a AstNode<'a>,
    checked: bool,
    ctx: &mut EmitContext<'_>,
) -> String {
    let body = render_fragment(ctx, |ctx| emit_list_item_children(node, ctx));
    if body.is_empty() {
        return String::new();
    }

    format!(
        "#silkprint-task-marker({checked});#h(0.2em);{body}",
        checked = if checked { "true" } else { "false" }
    )
}

fn emit_list_item_children<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>) {
    let children: Vec<_> = node.children().collect();

    for (index, child) in children.iter().copied().enumerate() {
        match extract_node(child) {
            ExtractedNode::Paragraph => emit_paragraph_contents(child, ctx),
            _ => emit_node(child, ctx),
        }

        let Some(next) = children.get(index + 1) else {
            break;
        };
        // A list right below a paragraph belongs to it, and gets the spacing of
        // its own items. After a blank line it would get that of a paragraph.
        let is_list = matches!(extract_node(next), ExtractedNode::List { .. });
        if !is_list && !ctx.out.ends_with("\n\n") {
            ctx.newline();
        }
        // Only a blank line keeps two paragraphs apart.
        let is_paragraph = |node| matches!(extract_node(node), ExtractedNode::Paragraph);
        if is_paragraph(child) && is_paragraph(next) {
            ctx.newline();
        }
    }
}

fn emit_description_list<'a>(node: &'a AstNode<'a>, ctx: &mut EmitContext<'_>) {
    ctx.newline();

    let mut items: Vec<(String, String)> = Vec::new();
    for child in node.children() {
        if !matches!(extract_node(child), ExtractedNode::DescriptionItem) {
            continue;
        }
        match (render_description_item(child, ctx), items.last_mut()) {
            ((Some(term), description), _) => items.push((term, description)),
            // Another definition of the term before it.
            ((None, description), Some((_, known))) => {
                known.push_str("\n\n");
                known.push_str(&description);
            }
            ((None, _), None) => {}
        }
    }

    for (index, (term, description)) in items.iter().enumerate() {
        ctx.push("/ ");
        ctx.push("#silkprint-term[");
        ctx.push(term.trim());
        ctx.push("]");
        ctx.push(": ");
        ctx.push(&indent_term_description(description.trim()));
        ctx.newline();

        if index + 1 < items.len() {
            ctx.newline();
        }
    }
}

fn render_description_item<'a>(
    node: &'a AstNode<'a>,
    ctx: &mut EmitContext<'_>,
) -> (Option<String>, String) {
    let mut term = None;
    let mut details = Vec::new();

    for child in node.children() {
        match extract_node(child) {
            ExtractedNode::DescriptionTerm => {
                let rendered = render_fragment(ctx, |ctx| emit_children(child, ctx));
                if !rendered.is_empty() {
                    term = Some(rendered);
                }
            }
            ExtractedNode::DescriptionDetails => {
                let rendered = render_fragment(ctx, |ctx| emit_list_item_children(child, ctx));
                if !rendered.is_empty() {
                    details.push(rendered);
                }
            }
            _ => {}
        }
    }

    (term, details.join("\n\n"))
}

fn indent_term_description(description: &str) -> String {
    let mut lines = description.lines();
    let Some(first) = lines.next() else {
        return String::new();
    };

    let mut out = first.to_string();
    for line in lines {
        out.push('\n');
        out.push_str("  ");
        out.push_str(line);
    }
    out
}

fn render_fragment(ctx: &mut EmitContext<'_>, render: impl FnOnce(&mut EmitContext<'_>)) -> String {
    let saved_out = std::mem::take(&mut ctx.out);
    let saved_indent = ctx.indent;
    let saved_tight = ctx.in_tight_list;
    let saved_table_alignments = ctx.table_alignments.clone();
    let saved_table_cell_index = ctx.table_cell_index;
    let saved_in_table_header = ctx.in_table_header;

    ctx.out = String::new();
    render(ctx);

    let fragment = ctx.out.trim().to_string();

    ctx.out = saved_out;
    ctx.indent = saved_indent;
    ctx.in_tight_list = saved_tight;
    ctx.table_alignments = saved_table_alignments;
    ctx.table_cell_index = saved_table_cell_index;
    ctx.in_table_header = saved_in_table_header;

    fragment
}

// ═══════════════════════════════════════════════════════════════════
// Footnote collection
// ═══════════════════════════════════════════════════════════════════

/// First-pass: walk the tree and render footnote definitions.
///
/// Returns a map from footnote name to the Typst-rendered content of
/// the definition body. These are inlined at `#footnote[...]` reference sites,
/// so a definition renders after the ones it references.
fn collect_footnote_definitions<'a>(
    root: &'a AstNode<'a>,
    images: &'a PreparedImages,
    fonts: &Fonts,
    labels: &Labels,
    diagrams: &mut Diagrams,
    warnings: &mut WarningCollector,
) -> HashMap<String, String> {
    let definitions: Vec<(String, &'a AstNode<'a>)> = root
        .descendants()
        .filter_map(|node| match &node.data.borrow().value {
            NodeValue::FootnoteDefinition(def) => Some((def.name.clone(), node)),
            _ => None,
        })
        .collect();
    let mut footnotes = Footnotes {
        definitions: definitions.iter().cloned().collect(),
        started: HashSet::new(),
        rendered: HashMap::new(),
        images,
        fonts,
        labels,
        diagrams,
        warnings,
    };
    for (name, _) in &definitions {
        footnotes.render(name);
    }
    footnotes.rendered
}

struct Footnotes<'a, 'w> {
    definitions: HashMap<String, &'a AstNode<'a>>,
    /// Breaks reference cycles: a footnote that leads back to itself finds no
    /// rendered body and falls back to a plain marker.
    started: HashSet<String>,
    rendered: HashMap<String, String>,
    images: &'w PreparedImages,
    fonts: &'w Fonts,
    labels: &'w Labels,
    diagrams: &'w mut Diagrams,
    warnings: &'w mut WarningCollector,
}

impl Footnotes<'_, '_> {
    /// Render one definition, first rendering every definition it references.
    fn render(&mut self, name: &str) {
        let mut waiting = vec![name.to_string()];
        while let Some(name) = waiting.last().cloned() {
            let Some(&node) = self.definitions.get(&name) else {
                waiting.pop();
                continue;
            };
            let references = footnote_references(node);
            if self.started.insert(name.clone()) {
                let new = |reference: &String| !self.started.contains(reference);
                waiting.extend(references.into_iter().filter(new));
                continue;
            }
            waiting.pop();
            if !self.rendered.contains_key(&name) {
                let body = self.body(node, !references.is_empty());
                self.rendered.insert(name, body);
            }
        }
    }

    fn body<'a>(&mut self, node: &'a AstNode<'a>, has_references: bool) -> String {
        // Footnotes that repeat footnotes that repeat footnotes add up fast.
        const MAX_COMBINED: usize = 16 * 1024;

        let mut ctx = EmitContext {
            out: String::new(),
            indent: 0,
            nesting: 0,
            footnotes: &self.rendered,
            labels: self.labels,
            table_alignments: Vec::new(),
            table_cell_index: 0,
            in_table_header: false,
            in_tight_list: false,
            images: self.images,
            fonts: self.fonts,
            diagrams: self.diagrams,
            warnings: self.warnings,
        };
        emit_children(node, &mut ctx);
        let body = ctx.out;
        if (has_references && body.len() > MAX_COMBINED) || !can_be_nested(&body) {
            self.warnings.push(SilkprintWarning::NestedTooDeeply);
            return escape_typst_content(&plain_text(node));
        }
        body
    }
}

/// The names of the footnotes that a definition refers to.
fn footnote_references<'a>(definition: &'a AstNode<'a>) -> Vec<String> {
    definition
        .descendants()
        .filter_map(|node| match &node.data.borrow().value {
            NodeValue::FootnoteReference(reference) => Some(reference.name.clone()),
            _ => None,
        })
        .collect()
}

/// Whether Typst can still parse this markup inside the rest of a document.
///
/// Footnotes are written out where they are referenced, so a chain of them
/// adds up to more than Typst's parser takes.
fn can_be_nested(markup: &str) -> bool {
    // Each of these uses up two of the parser's 256 levels, which leaves the
    // document around the footnote as many as it can need.
    const AROUND: usize = 64;
    let nested = format!("{}{markup}{}", "#f[".repeat(AROUND), "]".repeat(AROUND));
    let (errors, _) = typst::syntax::parse(&nested).errors_and_warnings();
    errors.is_empty()
}

// ═══════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════

/// Check whether a table's header row has all empty cells.
///
/// GFM syntax requires a header row, but the user may leave all cells blank
/// when the table is purely data (e.g., `| | | |`). We detect this so the
/// emitter can skip the empty row and avoid an empty accent-colored bar.
fn has_empty_header<'a>(table_node: &'a AstNode<'a>) -> bool {
    let Some(first_row) = table_node.children().next() else {
        return false;
    };
    let data = first_row.data.borrow();
    if !matches!(&data.value, NodeValue::TableRow(row) if row.header) {
        return false;
    }
    drop(data);

    first_row.children().all(|cell| {
        cell.descendants()
            .skip(1)
            .all(|node| match &node.data.borrow().value {
                NodeValue::Text(text) => text.trim().is_empty(),
                NodeValue::SoftBreak | NodeValue::LineBreak => true,
                _ => false,
            })
    })
}

/// Collect all plain text from a node's descendants into a buffer.
fn collect_text<'a>(node: &'a AstNode<'a>, buf: &mut String) {
    for child in node.descendants() {
        let data = child.data.borrow();
        if let NodeValue::Text(text) = &data.value {
            buf.push_str(text);
        }
    }
}

/// Everything a node says, without its formatting.
fn plain_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut text = String::new();
    for descendant in node.descendants() {
        match &descendant.data.borrow().value {
            NodeValue::Text(literal) => text.push_str(literal),
            NodeValue::Code(code) => text.push_str(&code.literal),
            NodeValue::Math(math) => text.push_str(&math.literal),
            NodeValue::ShortCode(code) => text.push_str(&code.emoji),
            NodeValue::SoftBreak | NodeValue::LineBreak => text.push(' '),
            NodeValue::CodeBlock(code) => {
                text.push(' ');
                text.push_str(&code.literal);
            }
            NodeValue::HtmlBlock(html) => {
                text.push(' ');
                text.push_str(&super::html::plain_text(&html.literal));
            }
            other if other.block() => text.push(' '),
            _ => {}
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn emit_image_placeholder(ctx: &mut EmitContext<'_>, label: &str, standalone: bool) {
    let escaped = escape_typst_content(label);

    if standalone {
        ctx.push("\n#align(center)[\n");
        ctx.push("#block(width: 80%, inset: 12pt, stroke: 0.5pt + luma(180), radius: 4pt)[\n");
        let _ = writeln!(
            ctx.out,
            "#align(center)[#text(size: 0.85em, fill: luma(120))[\\[image: {escaped}\\]]]"
        );
        ctx.push("]\n]\n");
    } else {
        let _ = write!(ctx.out, "\\[{escaped}\\]");
    }
}

fn emit_csv_table(ctx: &mut EmitContext<'_>, rows: &[Vec<String>]) {
    let align = super::csv::number_columns(rows)
        .into_iter()
        .map(|is_number| if is_number { "right" } else { "auto" })
        .collect::<Vec<_>>();
    let columns = align.len();
    if columns == 0 {
        return;
    }
    let align = align.join(", ");

    ctx.newline();
    let _ = writeln!(
        ctx.out,
        "#silkprint-headed(\n  columns: {columns},\n  align: ({align},),\n  header: ("
    );
    for (index, row) in rows.iter().enumerate() {
        for idx in 0..columns {
            let cell = row.get(idx).map_or("", String::as_str);
            let _ = writeln!(ctx.out, "  [{}],", escape_typst_content(cell));
        }
        ctx.push(if index == 0 { "  ),\n" } else { "" });
    }
    ctx.push(")\n");
}

fn is_standalone_image(node: &AstNode<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };

    if !matches!(extract_node(parent), ExtractedNode::Paragraph) {
        return false;
    }

    parent.children().count() == 1
}

/// Return a backtick fence long enough to not collide with `content`.
///
/// Scans for the longest run of backticks in the content and returns one more.
fn backtick_fence(content: &str) -> String {
    let mut max_run = 0_usize;
    let mut current_run = 0_usize;
    for c in content.chars() {
        if c == '`' {
            current_run += 1;
            max_run = max_run.max(current_run);
        } else {
            current_run = 0;
        }
    }
    let count = max_run.max(2) + 1; // minimum 3 backticks
    "`".repeat(count)
}

/// Escape text that joins raw HTML, so that `&lt;b&gt;` stays text.
fn escape_html_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Inspect a parsed AST for unusual content patterns and emit relevant warnings.
///
/// Returns `true` if the document parsed cleanly with no warnings.
pub fn check_content<'a>(root: &'a AstNode<'a>, warnings: &mut WarningCollector) -> bool {
    let initial_count = warnings.warnings().len();

    for node in root.descendants() {
        let data = node.data.borrow();
        if let NodeValue::CodeBlock(code_block) = &data.value {
            check_code_block_language(&code_block.info, warnings);
        }
    }

    warnings.warnings().len() == initial_count
}

/// Warn if a code block specifies an unrecognized language identifier.
fn check_code_block_language(info: &str, warnings: &mut WarningCollector) {
    let lang = code_fence_language(info);
    if lang.is_empty() {
        return;
    }

    if !is_known_code_fence_language(lang) {
        warnings.push(SilkprintWarning::UnknownLanguage {
            lang: lang.to_string(),
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use typst::syntax::{SyntaxKind, SyntaxNode};

    use super::*;

    #[test]
    fn options_enables_all_extensions() {
        let opts = comrak_options();
        assert!(opts.extension.strikethrough);
        assert!(opts.extension.table);
        assert!(opts.extension.autolink);
        assert!(opts.extension.tasklist);
        assert!(opts.extension.superscript);
        assert!(!opts.extension.subscript, "mark_subscripts owns this");
        assert!(opts.extension.footnotes);
        assert!(opts.extension.description_lists);
        assert!(opts.extension.highlight);
        assert!(opts.extension.underline);
        assert!(opts.extension.math_dollars);
        assert!(opts.extension.alerts);
        assert!(opts.extension.shortcodes);
        assert!(opts.extension.wikilinks_title_after_pipe);
        assert_eq!(
            opts.extension.front_matter_delimiter,
            Some("---".to_owned())
        );
    }

    #[test]
    fn parse_produces_ast() {
        let arena = comrak::Arena::new();
        let root = parse(&arena, "# Hello\n\nWorld");
        let children: Vec<_> = root.children().collect();
        assert!(children.len() >= 2, "expected heading + paragraph");
    }

    #[test]
    fn normalize_promotes_standalone_single_dollar_math() {
        let input = "Before\n\n$ integral_0^infinity e^(-x) dif x = 1 $\n\nAfter\n";
        let normalized = normalize_markdown(input);
        assert!(normalized.contains("$$ integral_0^infinity e^(-x) dif x = 1 $$"));
    }

    #[test]
    fn normalize_promotes_multiline_single_dollar_math() {
        let input = "$ f(x) &= x^2 + 2x + 1 \\\n  &= (x + 1)^2 $\n";
        let normalized = normalize_markdown(input);
        assert_eq!(
            normalized,
            "$$ f(x) &= x^2 + 2x + 1 \\\n  &= (x + 1)^2 $$\n"
        );
    }

    #[test]
    fn normalize_keeps_inline_math_untouched() {
        let input = "Euler's identity is $e^(i pi) + 1 = 0$.";
        assert_eq!(normalize_markdown(input), input);
    }

    fn typst(input: &str) -> String {
        emit(input)
    }

    #[test]
    fn in_document_links_jump_to_places_named_by_html() {
        let out = typst(
            "[a](#Page_5) [b](#title) [c](#gone) [d](#top)\n\n\
             <p><a href=\"#title\">e</a></p>\n\n<a id=\"Page_5\"></a>text\n\n\
             <a name=\"title\"></a>\n\n# Title\n\n<p id=\"unused\">x</p>\n",
        );
        assert!(out.contains("#link(<silkprint-anchor-0>)[a]"), "{out}");
        assert!(out.contains("#link(<silkprint-anchor-1>)[b]"), "{out}");
        assert!(out.contains("#link((page: 1, x: 0pt, y: 0pt))[d]"), "{out}");
        assert!(out.contains("#link(<silkprint-anchor-1>)[e]"), "{out}");
        assert!(
            out.contains("#metadata(none) <silkprint-anchor-0>\n\ntext"),
            "{out}"
        );
        assert_eq!(out.matches("#metadata").count(), 2, "{out}");
    }

    #[test]
    fn in_document_links_jump_to_labelled_headings() {
        let out = typst("# Intro\n\n[go](#the-end)\n\n## The End\n\n## Intro\n\n[up](#intro-1)\n");
        assert!(out.contains("#link(<silkprint-anchor-0>)[go]"), "{out}");
        assert!(out.contains("== The End <silkprint-anchor-0>\n"), "{out}");
        assert!(out.contains("== Intro <silkprint-anchor-1>\n"), "{out}");
        assert!(out.contains("\n= Intro\n"), "{out}");
    }

    #[test]
    fn links_to_missing_headings_never_name_a_label() {
        let out = typst("# Intro\n\n[go](#nowhere)\n");
        assert!(out.contains("#link(\"#nowhere\")[go]"), "{out}");
    }

    #[test]
    fn emphasis_inside_a_word_uses_the_function_form() {
        assert!(typst("un**believ**able").contains("un#strong[believ];able"));
        assert!(typst("a **b** c").contains("a #strong[b]; c"));
    }

    #[test]
    fn text_after_a_function_call_is_not_an_argument() {
        assert!(typst("x^2^(y)").contains("#super[2];(y)"));
        assert!(typst("x^2^; z").contains("#super[2];; z"));
    }

    #[test]
    fn inline_code_with_backticks_becomes_a_raw_call() {
        assert!(typst("``a`b``").contains("#raw(\"a`b\")"));
        assert!(typst("`plain`").contains("`plain`"));
    }

    #[test]
    fn images_without_alt_text_get_no_caption() {
        let out = typst("![](pic.png)");
        assert!(out.contains("image(\"pic.png\")"), "{out}");
        assert!(!out.contains("caption"), "{out}");
    }

    #[test]
    fn normalize_tracks_the_fence_that_is_actually_open() {
        let input = "````md\n```\n$ x = y $\n````\n\n$ a = b $\n";
        assert_eq!(
            normalize_markdown(input),
            "````md\n```\n$ x = y $\n````\n\n$$ a = b $$\n"
        );
    }

    #[test]
    fn normalize_keeps_code_fence_math_untouched() {
        let input = "```typ\n$ x = y $\n```\n";
        assert_eq!(normalize_markdown(input), input);
    }

    #[test]
    fn check_content_defers_remote_image_warnings() {
        let arena = comrak::Arena::new();
        let root = parse(&arena, "![alt](https://example.com/img.png)");
        let mut warnings = WarningCollector::new();
        let clean = check_content(root, &mut warnings);
        assert!(clean);
        assert!(warnings.is_empty());
    }

    #[test]
    fn check_content_warns_unknown_language() {
        let arena = comrak::Arena::new();
        let root = parse(&arena, "```qwxyz\ncode\n```");
        let mut warnings = WarningCollector::new();
        let clean = check_content(root, &mut warnings);
        assert!(!clean);
        assert_eq!(warnings.warnings().len(), 1);
    }

    #[test]
    fn check_content_accepts_known_language() {
        let arena = comrak::Arena::new();
        let root = parse(&arena, "```rust\nfn main() {}\n```");
        let mut warnings = WarningCollector::new();
        let clean = check_content(root, &mut warnings);
        assert!(clean);
        assert!(warnings.is_empty());
    }

    #[test]
    fn check_content_accepts_math_language() {
        let arena = comrak::Arena::new();
        let root = parse(&arena, "```math\nE = m c^2\n```");
        let mut warnings = WarningCollector::new();
        let clean = check_content(root, &mut warnings);
        assert!(clean);
        assert!(warnings.is_empty());
    }

    #[test]
    fn check_content_accepts_csv_language() {
        let arena = comrak::Arena::new();
        let root = parse(&arena, "```csv\nname,count\nalpha,1\n```");
        let mut warnings = WarningCollector::new();
        let clean = check_content(root, &mut warnings);
        assert!(clean);
        assert!(warnings.is_empty());
    }

    #[test]
    fn check_content_ignores_empty_language() {
        let arena = comrak::Arena::new();
        let root = parse(&arena, "```\nplain code\n```");
        let mut warnings = WarningCollector::new();
        let clean = check_content(root, &mut warnings);
        assert!(clean);
    }

    // ─── Emitter tests ──────────────────────────────────────────

    fn test_theme() -> ResolvedTheme {
        ResolvedTheme {
            tokens: crate::theme::tokens::ThemeTokens::default(),
            tmtheme_xml: String::new(),
        }
    }

    fn emit(markdown: &str) -> String {
        emit_with_warnings(markdown).0
    }

    fn emit_with_warnings(markdown: &str) -> (String, Vec<SilkprintWarning>) {
        let arena = comrak::Arena::new();
        let root = parse(&arena, markdown);
        let theme = test_theme();
        let images = PreparedImages::as_written(&["pic.png"]);
        let mut warnings = WarningCollector::new();
        let (markup, _) = emit_typst(root, &theme, &images, &Fonts::load(&[]), &mut warnings);
        (markup, warnings.into_warnings())
    }

    #[test]
    fn emit_broken_mermaid_as_its_source() {
        let result = emit("```mermaid\nflowchart LR\n  A -->\n```\n");
        assert!(
            result.contains("```mermaid\nflowchart LR\n  A -->\n```"),
            "got: {result}"
        );
        assert!(!result.contains("#image"), "got: {result}");
    }

    #[test]
    fn emit_mermaid_in_a_footnote_as_its_own_diagram() {
        let result = emit(
            "```mermaid\npie\n  \"a\": 1\n```\n\nNote[^a].\n\n\
             [^a]: Look:\n\n    ```mermaid\n    pie\n      \"b\": 1\n    ```\n",
        );
        assert!(result.contains("/__mermaid_1.svg"), "got: {result}");
        assert!(result.contains("/__mermaid_2.svg"), "got: {result}");
    }

    #[test]
    fn emit_heading() {
        let result = emit("# Hello World");
        assert!(result.contains("= Hello World"));
    }

    #[test]
    fn emit_h2() {
        let result = emit("## Section");
        assert!(result.contains("== Section"));
    }

    #[test]
    fn emit_bold() {
        let result = emit("**bold text**");
        assert!(result.contains("#strong[bold text];"));
    }

    #[test]
    fn emit_italic() {
        let result = emit("*italic text*");
        assert!(result.contains("#emph[italic text];"));
    }

    #[test]
    fn emit_strikethrough() {
        let result = emit("~~struck~~");
        assert!(result.contains("#strike[struck]"));
    }

    #[test]
    fn emit_subscript_from_single_tildes() {
        let result = emit("H~2~O and ~**bold**~ and ~~gone~~");
        assert!(result.contains("H#sub[2];O"), "got: {result}");
        assert!(result.contains("#sub[#strong[bold];];"), "got: {result}");
        assert!(result.contains("#strike[gone]"), "got: {result}");
        let result = emit("x ~\\+~ and ~~\\+~~");
        assert!(result.contains("x #sub["), "got: {result}");
        assert!(result.contains("#strike["), "got: {result}");
    }

    #[test]
    fn emit_approximate_tildes_as_text() {
        let result = emit("Runs in ~5 ms (~9 ms peak), or **~72 characters** a line.");
        assert!(!result.contains("#sub"), "got: {result}");
        assert!(result.contains("(\\~9 ms peak)"), "got: {result}");
        assert!(
            result.contains("#strong[\\~72 characters];"),
            "got: {result}"
        );
    }

    #[test]
    fn emit_footnote_referenced_from_another_footnote() {
        let result = emit("One[^a].\n\n[^a]: Outer[^b].\n[^b]: Inner.\n");
        assert!(
            result.contains("One#footnote[Outer#footnote[Inner.];\\.];\\."),
            "got: {result}"
        );
    }

    #[test]
    fn emit_cyclic_footnotes_terminates() {
        let result = emit("One[^a].\n\n[^a]: Outer[^b].\n[^b]: Back[^a].\n");
        assert!(
            result.contains("One#footnote[Outer#footnote[Back#super[a];\\.];\\.];\\."),
            "got: {result}"
        );
    }

    #[test]
    fn emit_inline_code() {
        let result = emit("`code`");
        assert!(result.contains("`code`"));
    }

    #[test]
    fn emit_link() {
        let result = emit("[Click](https://example.com)");
        assert!(result.contains("#link(\"https://example.com\")[Click]"));
    }

    #[test]
    fn emit_wikilink_targets_markdown_file() {
        let result = emit("[[Guide]]");
        assert!(result.contains("#link(\"Guide.md\")[Guide]"));
    }

    #[test]
    fn emit_code_block() {
        let result = emit("```rust\nfn main() {}\n```");
        assert!(result.contains("```rust"));
        assert!(result.contains("fn main() {}"));
    }

    #[test]
    fn emit_blockquote() {
        let result = emit("> A quote");
        assert!(result.contains("#quote(block: true)"));
    }

    #[test]
    fn emit_horizontal_rule() {
        let result = emit("---");
        assert!(result.contains("#silkprint-rule\n"));
    }

    #[test]
    fn emit_unordered_list() {
        let result = emit("- item one\n- item two");
        assert!(result.contains("#list("));
        assert!(result.contains("[item one]"));
        assert!(result.contains("[item two]"));
    }

    #[test]
    fn emit_ordered_list() {
        let result = emit("1. first\n2. second");
        assert!(result.contains("#enum("));
        assert!(result.contains("enum.item(1)[first]"));
        assert!(result.contains("enum.item(2)[second]"));
    }

    #[test]
    fn a_dollar_before_a_letter_is_only_a_dollar() {
        let formulas = |source: &str| {
            let arena = comrak::Arena::new();
            let root = parse(&arena, source);
            root.descendants()
                .filter(|node| matches!(node.data.borrow().value, NodeValue::Math(_)))
                .count()
        };
        assert_eq!(formulas("PATH=$HOME/bin:$PATH and $A:$B"), 0);
        assert_eq!(formulas("$x^2$, ($y$) and $z$-axis"), 3);
    }

    #[test]
    fn emit_inline_math() {
        let result = emit("Inline math: $x^2$.");
        assert!(result.contains("$x^2$"));
    }

    #[test]
    fn emit_display_math() {
        let result = emit("$$\nE = mc^2\n$$");
        assert!(result.contains("$ E = m c^(2) $"));
    }

    #[test]
    fn emit_math_code_fence_as_display_math() {
        let result = emit("```math\nE = m c^2\n```");
        assert!(result.contains("$ E = m c^2 $"));
        assert!(!result.contains("```math"));
    }

    #[test]
    fn emit_standalone_single_dollar_math_as_display() {
        let result = emit("$ integral_0^infinity e^(-x) dif x = 1 $");
        assert!(result.contains("$ integral_0^infinity e^(-x) dif x = 1 $"));
        assert!(!result.contains("\\$"));
        assert!(!result.contains("#super["));
    }

    #[test]
    fn emit_table() {
        let result = emit("| A | B |\n|---|---|\n| 1 | 2 |");
        assert!(result.contains("#silkprint-headed("));
        assert!(
            result.contains("header: (\n  [A],\n  [B],\n  ),\n  [1]"),
            "{result}"
        );
        assert!(result.contains("columns: 2"));
    }

    #[test]
    fn a_div_centers_the_markdown_between_its_tags() {
        let page = "<div align=\"center\">\n\n# Name\n\ntext\n\n- item\n\n<img alt=x>\n\n</div>\n\nafter\n";
        let result = typst(page);
        let centered = |body: &str| {
            let mut parts = result.split("#align(center)[").skip(1);
            parts.any(|part| part.split("]\n").next().is_some_and(|it| it.contains(body)))
        };
        assert!(centered("Name"), "{result}");
        assert!(centered("text"), "{result}");
        assert!(!centered("item"), "{result}");
        assert!(!centered("after"), "{result}");
        assert!(typst("<center>\n\na</center>\n\nb\n").ends_with("\nb\n"));
    }

    #[test]
    fn lists_say_whether_they_are_loose() {
        // No blank line above the nested list, so it keeps its own spacing.
        let nested = typst("- a\n  - b\n- c\n");
        assert_eq!(nested, "\n#list(\n  [a\n#list(\n  [b],\n)],\n  [c],\n)\n");
        let loose = "tight: false,\n  spacing: silkprint-loose,";
        assert!(!typst("- [ ] a\n- [x] b\n").contains(loose));
        for source in ["- a\n\n- b\n", "1. a\n\n2. b\n", "- [ ] a\n\n- [x] b\n"] {
            assert!(typst(source).contains(loose), "{source:?}");
        }
    }

    #[test]
    fn paragraphs_in_lists_stay_apart() {
        let item = typst("1. first\n\n   second\n");
        assert!(item.contains("[first\n\nsecond]"), "{item}");

        let definition = typst("term\n\n: first\n\n  second\n\n: other\n");
        assert!(
            definition.contains(": first\n  \n  second\n  \n  other"),
            "{definition}"
        );
    }

    #[test]
    fn alert_titles_are_text() {
        let result = typst("> [!NOTE] Use #hashtags *now*\n> body\n");

        assert!(result.contains("Use \\#hashtags \\*now\\*"), "{result}");
    }

    #[test]
    fn a_table_without_headings_has_no_header() {
        let result = typst("| | |\n|---|---|\n| a | b |\n");

        assert!(result.contains("\n#table(\n  columns: 2,"), "{result}");
        assert!(!result.contains("header"), "{result}");
        assert!(!result.contains("  [],"), "{result}");
    }

    #[test]
    fn emit_csv_fence_as_table() {
        let result = emit("```csv\nname,count\nalpha,1\n```");
        assert!(result.contains("#silkprint-headed("));
        assert!(
            result.contains("header: (\n  [name],\n  [count],\n  ),"),
            "{result}"
        );
        assert!(result.contains("columns: 2"));
        assert!(result.contains("[alpha]"));
        assert!(!result.contains("```csv"));
    }

    #[test]
    fn emit_escapes_special_chars() {
        let escaped = escape_typst_content("# Hello *world* _foo_");
        assert_eq!(escaped, "\\# Hello \\*world\\* \\_foo\\_");
    }

    #[test]
    fn emit_field_stack_preserves_soft_breaks() {
        let result = emit(
            "**Repo:** Example\n**Section:** Apps -> networking/infra\n**Format:** `- [NAME](URL) - DESCRIPTION.`",
        );
        assert!(
            result.contains(
                "#strong[Repo:]; Example #linebreak();\n#strong[Section:]; Apps -\\> networking/infra #linebreak();\n#strong[Format:];"
            )
        );
    }

    #[test]
    fn emit_tight_list_field_stack_preserves_soft_breaks() {
        let result = emit("- **Repo:** Example\n  **Section:** Apps");
        assert!(result.contains(
            "#list(\n  [#block(width: 100%)[\n#set par(justify: false)\n#strong[Repo:]; Example #linebreak();\n#strong[Section:]; Apps\n]],"
        ));
    }

    #[test]
    fn emit_field_stack_joins_wrapped_continuation_lines() {
        // Regression: long field values that wrap onto continuation lines used
        // to break field-stack detection (the continuation line doesn't start
        // with a label). The fix treats continuation lines as part of the
        // previous field and joins them with a space.
        let result = emit(
            "**Status:** Living document\n\
             **Scope:** `foo::bar`, `foo::baz`,\n\
             `foo::qux`\n\
             **Related:** `docs/one.md`,\n\
             `docs/two.md`",
        );
        assert!(result.contains("#block(width: 100%)["), "got: {result}");
        assert!(result.contains("#set par(justify: false)"), "got: {result}");
        assert!(
            result.contains("#strong[Status:]; Living document #linebreak();"),
            "got: {result}"
        );
        assert!(
            result.contains("`foo::bar`, `foo::baz`, `foo::qux`"),
            "continuation should join with a space; got: {result}"
        );
        assert!(
            result.contains("`docs/one.md`, `docs/two.md`"),
            "got: {result}"
        );
        assert!(
            result.contains("#linebreak();\n#strong[Related:];"),
            "Related should be its own line; got: {result}"
        );
    }

    #[test]
    fn emit_regular_paragraph_with_bold_lead_is_not_field_stack() {
        // A single bolded lead-in followed by normal wrapped prose is NOT a
        // field stack — it's just a paragraph. Needs the 2+ label requirement.
        let result = emit("**Note:** this wraps\nonto a second line of prose.");
        assert!(!result.contains("#block(width: 100%)["), "got: {result}");
        assert!(!result.contains("#linebreak()"), "got: {result}");
    }

    #[test]
    fn emit_regular_soft_breaks_as_plain_newlines() {
        let result = emit("This line wraps\ninto the same paragraph.");
        assert!(result.contains("This line wraps\ninto the same paragraph."));
        assert!(!result.contains("This line wraps #linebreak();\ninto the same paragraph."));
    }

    #[test]
    fn emit_hard_break() {
        let result = emit("line one  \nline two");
        assert!(result.contains("#linebreak()"));
    }

    /// Elements only go wrong where they touch: `/` next to bold opened a
    /// comment, and `(` after a subscript became a function call.
    #[test]
    fn no_combination_of_inlines_reaches_typst_as_code() {
        const PIECES: &[&str] = &[
            "a",
            " ",
            "1",
            ". b",
            "- b",
            "/",
            "//",
            "\\*/",
            "\\`",
            ";",
            ".evil",
            "(evil())",
            "#evil()",
            "**b**",
            "*i*",
            "~~s~~",
            "x^2^",
            "x~2~",
            "==m==",
            "`*/ #evil() `",
            "``a`#evil()``",
            "$x$",
            "[l](u)",
            "[e]()",
            "<b>h</b>",
            "<b>&lt;i>#evil()</b>",
            "<i>#evil()</i>",
            "<sub>2</sub>",
            "<span>(evil())</span>",
            "<code>*/ #evil() </code>",
            "<br>",
            "<a name=\"x\"></a>",
            "<a href=\"u\"></a>",
            "![p](pic.png)",
            "![p](gone.png)",
            "[^f]",
        ];
        const PLACES: &[(&str, &str)] = &[
            ("", ""),
            ("a", ""),
            ("# ", ""),
            ("two\n", "\n==="),
            ("- ", ""),
            ("- [ ] ", ""),
            ("| h |\n|---|\n| ", " |"),
            ("> [!NOTE] ", "\n> body"),
            ("", "\n\n: details"),
            ("term\n\n: ", ""),
            ("**A:** b\n**C:** ", ""),
            ("<p>", "</p>"),
            ("<h2>", "</h2>"),
            ("<ul><li>", "</li></ul>"),
            ("<table><tr><th>", "</th></tr></table>"),
        ];

        let theme = test_theme();
        let images = PreparedImages::as_written(&["pic.png"]);
        let fonts = Fonts::load(&[]);
        let check = |body: &str| {
            let arena = comrak::Arena::new();
            let root = parse(&arena, &format!("{body}\n\n[^f]: note\n"));
            let mut warnings = WarningCollector::new();
            let (markup, _) = emit_typst(root, &theme, &images, &fonts, &mut warnings);
            assert_eq!(mistake(&markup), None, "{body:?} became {markup:?}");
        };
        for first in PIECES {
            for second in PIECES {
                for (before, after) in PLACES {
                    check(&format!("{before}{first}{second}{after}"));
                }
            }
        }
    }

    /// What goes wrong in the Typst for a document, if anything does.
    #[cfg(feature = "formats")]
    pub(crate) fn mistake_in(markdown: &str) -> Option<String> {
        static FONTS: std::sync::LazyLock<Fonts> = std::sync::LazyLock::new(|| Fonts::load(&[]));
        let arena = comrak::Arena::new();
        let root = parse(&arena, markdown);
        let images = PreparedImages::as_written(&["pic.png"]);
        let mut warnings = WarningCollector::new();
        let (markup, _) = emit_typst(root, &test_theme(), &images, &FONTS, &mut warnings);
        mistake(&markup).map(|problem| format!("{problem} in {markup}"))
    }

    /// A syntax error, a comment that hides text, or `evil` as code.
    fn mistake(markup: &str) -> Option<String> {
        fn find(node: &SyntaxNode) -> Option<String> {
            match node.kind() {
                SyntaxKind::LineComment | SyntaxKind::BlockComment => Some("comment".to_string()),
                SyntaxKind::Ident if node.leaf_text() == "evil" => Some("code".to_string()),
                _ => node.children().find_map(find),
            }
        }
        let tree = typst::syntax::parse(markup);
        let error = tree
            .errors_and_warnings()
            .0
            .first()
            .map(|error| error.message.to_string());
        error.or_else(|| find(&tree))
    }

    #[test]
    fn a_wrapped_title_stays_one_heading() {
        for (source, expected) in [
            ("One\ntwo\n===\n", "\n= One two\n"),
            ("One\\\ntwo\n===\n", "\n= One #linebreak(); two\n"),
        ] {
            assert_eq!(typst(source), expected);
        }
    }

    #[test]
    fn links_without_an_address_become_text() {
        let (markup, warnings) = emit_with_warnings("[go]() and <a name=\"top\"></a>here");
        assert_eq!(markup, "\ngo and here\n");
        assert!(
            matches!(&warnings[..], [SilkprintWarning::LinkValidationFailed { target, .. }] if target == "go"),
            "{warnings:?}"
        );
    }

    #[test]
    fn escaped_tags_inside_html_stay_text() {
        assert!(typst("<b>&lt;i&gt; &amp;amp;</b>").contains("#strong[\\<i\\> &amp;];"));
    }
}
