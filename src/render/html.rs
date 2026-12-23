//! HTML-to-Typst converter for embedded HTML blocks and inline HTML.
//!
//! `SilkPrint`'s markdown pipeline encounters raw HTML in two forms:
//! - **Block HTML**: `<table>`, `<div align="center">`, etc.
//! - **Inline HTML**: `<strong>`, `<a>`, `<br>`, etc.
//!
//! This module parses HTML via `scraper` and emits equivalent Typst markup,
//! pushing warnings for unsupported tags and image fallbacks when needed.

use std::fmt::Write;

use ego_tree::NodeRef;
use scraper::Html;
use scraper::node::{Element, Node};

use crate::warnings::{SilkprintWarning, WarningCollector};

use super::anchors::Labels;
use super::escape::{escape_typst_content, typst_inline_code};
use super::image::PreparedImages;

pub(crate) mod cells;
mod images;
mod links;
pub(crate) mod open;
mod tables;
pub(crate) mod tags;

pub(crate) use images::collect_sources as collect_image_sources;

/// Elements inside each other before the rest is set as plain text. Together
/// with the Markdown around them they have to fit what Typst can nest, see
/// `MAX_NESTING` in the Markdown emitter.
const MAX_NESTING: usize = 24;

/// What HTML refers to in the document around it.
#[derive(Clone, Copy)]
pub(super) struct Around<'a> {
    pub images: &'a PreparedImages,
    pub labels: &'a Labels,
}

// ─── Public API ──────────────────────────────────────────────────────

/// Convert a block-level HTML string into Typst markup.
///
/// Parses the HTML as a full document and walks the DOM tree, emitting
/// Typst equivalents for supported elements.
pub(super) fn emit_html_block(
    html: &str,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) -> String {
    if tags::too_deep(html) {
        warnings.push(SilkprintWarning::NestedTooDeeply);
        return format!("\n{}\n", escape_typst_content(&plain_text(html)));
    }

    let doc = Html::parse_document(html);
    let mut out = String::new();

    for child in doc.tree.root().children() {
        emit_dom_node(child, &mut out, around, warnings, Context::Block);
    }

    out
}

/// Convert an inline HTML fragment into Typst markup.
///
/// Parses the HTML as a fragment and emits only inline-level Typst.
pub(super) fn emit_html_inline(
    html: &str,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) -> String {
    if tags::too_deep(html) {
        warnings.push(SilkprintWarning::NestedTooDeeply);
        return escape_typst_content(&plain_text(html));
    }

    let doc = Html::parse_fragment(html);
    let mut out = String::new();

    for child in doc.tree.root().children() {
        emit_dom_node(child, &mut out, around, warnings, Context::Inline);
    }

    out
}

/// The text of an HTML fragment, without its tags.
pub(super) fn plain_text(html: &str) -> String {
    tags::text(html)
}

// ─── Internal Types ──────────────────────────────────────────────────

/// Whether we're emitting block-level, inline-level, or table-cell content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Context {
    Block,
    Inline,
    /// Inside a table cell — images use bare `image()` instead of `#figure()`.
    TableCell,
}

// ─── DOM Walker ──────────────────────────────────────────────────────

/// Recursively emit a single DOM node and its children.
fn emit_dom_node(
    node: NodeRef<'_, Node>,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
    ctx: Context,
) {
    match node.value() {
        Node::Text(text) => {
            out.push_str(&escape_typst_content(text));
        }

        Node::Element(el) => {
            let parents = node.ancestors().filter(|node| node.value().is_element());
            if parents.count() >= MAX_NESTING {
                let mut text = String::new();
                collect_text(node, &mut text);
                out.push_str(&escape_typst_content(&text));
                warnings.push(SilkprintWarning::NestedTooDeeply);
                return;
            }
            emit_element(el.name(), node, el, out, around, warnings, ctx);
        }

        // Document/Fragment roots, doctype, comments — recurse through children
        _ => {
            for child in node.children() {
                emit_dom_node(child, out, around, warnings, ctx);
            }
        }
    }
}

/// Dispatch an element node to the appropriate handler by tag name.
#[allow(clippy::too_many_lines)]
fn emit_element(
    tag: &str,
    node: NodeRef<'_, Node>,
    el: &Element,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
    ctx: Context,
) {
    match tag {
        // ─── Headings ────────────────────────────────────────────
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            if ctx == Context::Block {
                emit_heading(tag, node, el, out, around, warnings);
            } else {
                // A cell or a link can't hold a section title, only bold text.
                emit_call("strong", node, out, around, warnings, ctx);
                out.push('\n');
            }
        }

        // ─── Block containers ────────────────────────────────────
        "p" | "div" | "center" | "section" | "article" | "header" | "footer" | "main" | "nav"
        | "aside" | "address" | "figure" | "figcaption" => {
            if ctx != Context::Block {
                // In inline/table-cell context, just emit children directly
                emit_children(node, out, around, warnings, ctx);
                return;
            }
            emit_aligned_block(node, el, out, around, warnings);
        }

        "blockquote" => {
            out.push('\n');
            emit_call("quote(block: true)", node, out, around, warnings, ctx);
            out.push('\n');
        }

        // ─── Table ───────────────────────────────────────────────
        "table" => tables::emit(node, out, around, warnings),

        // ─── Images ──────────────────────────────────────────────
        "img" => images::emit(el, out, around, ctx),

        // ─── Links ───────────────────────────────────────────────
        "a" => links::emit(node, el, out, around, warnings),

        // ─── Inline formatting ───────────────────────────────────
        "strong" | "b" => emit_call("strong", node, out, around, warnings, ctx),
        "em" | "i" | "cite" | "dfn" | "var" => {
            emit_call("emph", node, out, around, warnings, ctx);
        }
        "s" | "del" | "strike" => emit_call("strike", node, out, around, warnings, ctx),
        "u" | "ins" => emit_call("underline", node, out, around, warnings, ctx),
        "mark" => emit_call("highlight", node, out, around, warnings, ctx),
        "sub" => emit_call("sub", node, out, around, warnings, ctx),
        "sup" => emit_call("super", node, out, around, warnings, ctx),

        "code" | "kbd" | "samp" | "tt" => {
            let mut literal = String::new();
            collect_text(node, &mut literal);
            out.push_str(&typst_inline_code(&literal));
        }

        // ─── Line break ─────────────────────────────────────────
        "br" => {
            out.push_str("#linebreak();\n");
        }

        // ─── Horizontal rule ────────────────────────────────────
        "hr" => {
            if ctx == Context::Block {
                out.push_str("#silkprint-rule\n");
            }
        }

        // ─── Lists ──────────────────────────────────────────────
        "ul" => emit_list("list", node, out, around, warnings),
        "ol" => emit_list("enum", node, out, around, warnings),
        "dl" => emit_terms(node, out, around, warnings),

        // ─── Disclosure ──────────────────────────────────────────
        // Paper can't fold, so the summary is a line above the details.
        "summary" => {
            out.push('\n');
            emit_call("strong", node, out, around, warnings, ctx);
            out.push_str("\n\n");
        }

        // ─── Transparent wrappers ────────────────────────────────
        // Table section wrappers, stray row/cell elements, list items
        // outside list context, spans, and structural html/head/body
        // all just pass through to their children.
        "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "li" | "dt" | "dd" | "span"
        | "details" | "html" | "head" | "body" | "small" | "big" | "abbr" | "font" | "label"
        | "time" | "q" | "picture" | "source" => {
            emit_children(node, out, around, warnings, ctx);
        }

        // ─── What browsers don't show ────────────────────────────
        "script" | "style" | "title" | "template" | "noscript" => {}

        // ─── Unknown tags ────────────────────────────────────────
        _ => {
            warnings.push(SilkprintWarning::UnsupportedHtmlTag {
                tag: tag.to_string(),
            });
            emit_children(node, out, around, warnings, ctx);
        }
    }
}

// ─── Element Handlers ────────────────────────────────────────────────

/// Emit a heading element (h1-h6), optionally wrapped in `#align(...)`.
fn emit_heading(
    tag: &str,
    node: NodeRef<'_, Node>,
    el: &Element,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) {
    let level = heading_level(tag);
    let prefix = "=".repeat(level);

    let mut content = String::new();
    emit_children(node, &mut content, around, warnings, Context::Inline);

    // Strip line breaks (`\` + newline) and collapse whitespace in heading text.
    // HTML headings like `<h1><br>Title<br></h1>` shouldn't produce Typst breaks.
    let content = clean_heading_content(&content);

    if content.is_empty() {
        return;
    }

    if let Some(align) = parse_alignment(el) {
        let _ = writeln!(out, "#align({align})[{prefix} {content}]");
    } else {
        let _ = writeln!(out, "{prefix} {content}");
    }
}

/// Emit a `<p>` or `<div>` with optional alignment.
fn emit_aligned_block(
    node: NodeRef<'_, Node>,
    el: &Element,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) {
    let mut content = String::new();
    emit_children(node, &mut content, around, warnings, Context::Block);

    // A paragraph of its own, also right behind another one.
    if !out.is_empty() {
        out.push('\n');
    }
    let centered = (el.name() == "center").then_some("center");
    if let Some(align) = parse_alignment(el).or(centered) {
        let _ = writeln!(out, "#align({align})[{content}]");
    } else {
        out.push_str(&content);
        out.push_str("\n\n");
    }
}

/// Emit a list of terms and what they mean.
fn emit_terms(
    node: NodeRef<'_, Node>,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) {
    let mut items: Vec<(String, String)> = Vec::new();
    // Pairs may be grouped in a `<div>`.
    for child in node.descendants().skip(1) {
        let name = child.value().as_element().map(Element::name);
        let is_term = name == Some("dt");
        let list = child.ancestors().find(|it| {
            let element = it.value().as_element();
            element.is_some_and(|element| matches!(element.name(), "dl" | "dt" | "dd"))
        });
        if !(is_term || name == Some("dd")) || list.map(|list| list.id()) != Some(node.id()) {
            continue;
        }
        let mut content = String::new();
        emit_children(child, &mut content, around, warnings, Context::Inline);
        match items.last_mut() {
            Some((term, meaning)) if is_term && meaning.is_empty() => {
                let _ = write!(term, ", {}", content.trim());
            }
            _ if is_term => items.push((content.trim().to_string(), String::new())),
            Some((_, meaning)) => {
                let _ = write!(meaning, "{}\n\n", content.trim());
            }
            None => items.push((String::new(), content)),
        }
    }
    if items.is_empty() {
        return;
    }
    out.push_str("\n#terms(\n");
    for (term, meaning) in items {
        let _ = writeln!(
            out,
            "  terms.item([#silkprint-term[{term}]], [{}]),",
            meaning.trim()
        );
    }
    out.push_str(")\n");
}

/// Emit a list as a call to `func`, either `list` or `enum`.
fn emit_list(
    func: &str,
    node: NodeRef<'_, Node>,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) {
    let mut items: Vec<String> = Vec::new();
    for child in node.children() {
        let mut content = String::new();
        emit_dom_node(child, &mut content, around, warnings, Context::Inline);
        let content = content.trim();
        if child
            .value()
            .as_element()
            .is_some_and(|el| el.name() == "li")
        {
            items.push(content.to_string());
        } else if !content.is_empty() {
            // Not valid, but common: a nested list next to the items.
            match items.last_mut() {
                Some(item) => {
                    item.push('\n');
                    item.push_str(content);
                }
                None => items.push(content.to_string()),
            }
        }
    }
    if items.is_empty() {
        return;
    }

    let _ = writeln!(out, "\n#{func}(");
    for item in items {
        let _ = writeln!(out, "  [{item}],");
    }
    out.push_str(")\n");
}

/// Emit an element as a call to a Typst function.
///
/// The semicolon ends the call, so that text right after it stays text.
fn emit_call(
    func: &str,
    node: NodeRef<'_, Node>,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
    ctx: Context,
) {
    let _ = write!(out, "#{func}[");
    emit_children(node, out, around, warnings, ctx);
    out.push_str("];");
}

// ─── Shared Helpers ──────────────────────────────────────────────────

/// Emit all children of a node into the output buffer.
fn emit_children(
    node: NodeRef<'_, Node>,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
    ctx: Context,
) {
    for child in node.children() {
        emit_dom_node(child, out, around, warnings, ctx);
    }
}

/// Collect raw text from all descendant text nodes (no escaping).
fn collect_text(node: NodeRef<'_, Node>, out: &mut String) {
    for descendant in node.descendants() {
        if let Node::Text(text) = descendant.value() {
            out.push_str(text);
        }
    }
}

/// Strip Typst line break primitives and collapse whitespace in heading content.
///
/// HTML headings often contain `<br>` tags for layout purposes (e.g., GitHub README
/// headers like `<h1><br>Title<br></h1>`). These produce explicit line breaks that
/// look terrible inside Typst headings. We strip them and collapse runs of whitespace.
fn clean_heading_content(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for part in s.split_inclusive("#linebreak();") {
        // Written out in the title, it has a backslash in front.
        let text = part.strip_suffix("#linebreak();").filter(|text| {
            let slashes = text.len() - text.trim_end_matches('\\').len();
            slashes % 2 == 0
        });
        out.push_str(text.unwrap_or(part));
        if text.is_some() {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse the `align` attribute into a Typst alignment keyword.
fn parse_alignment(el: &Element) -> Option<&'static str> {
    el.attr("align")
        .and_then(|a| match a.to_lowercase().as_str() {
            "center" => Some("center"),
            "right" => Some("right"),
            "left" => Some("left"),
            _ => None,
        })
}

/// Extract heading level from tag name (h1 -> 1, h6 -> 6).
fn heading_level(tag: &str) -> usize {
    tag.strip_prefix('h')
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(1)
}

// ─── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::image::PreparedImages;
    use crate::warnings::WarningCollector;

    type Emit = fn(&str, &Around<'_>, &mut WarningCollector) -> String;

    fn emit(html: &str, w: &mut WarningCollector, emit: Emit) -> String {
        let images = PreparedImages::as_written(&["logo.png", "wide.png", "photo.jpg", "icon.png"]);
        let labels = Labels::default();
        let around = Around {
            images: &images,
            labels: &labels,
        };
        emit(html, &around, w)
    }

    fn emit_html_block(html: &str, w: &mut WarningCollector) -> String {
        emit(html, w, super::emit_html_block)
    }

    fn emit_html_inline(html: &str, w: &mut WarningCollector) -> String {
        emit(html, w, super::emit_html_inline)
    }

    #[test]
    fn test_centered_heading() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<h1 align=\"center\">Title</h1>", &mut w);
        assert!(result.contains("#align(center)"), "got: {result}");
        assert!(result.contains("= Title"), "got: {result}");
    }

    #[test]
    fn test_heading_levels() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<h3>Third</h3>", &mut w);
        assert!(result.contains("=== Third"), "got: {result}");
    }

    #[test]
    fn test_table() {
        let mut w = WarningCollector::new();
        let result = emit_html_block(
            "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>",
            &mut w,
        );
        assert!(result.contains("#silkprint-headed(table("), "got: {result}");
        assert!(result.contains("columns: 2"), "got: {result}");
        assert!(result.contains("[#strong[A];]"), "got: {result}");
    }

    #[test]
    fn test_table_with_sections() {
        let mut w = WarningCollector::new();
        let result = emit_html_block(
            "<table><thead><tr><th>H</th></tr></thead><tbody><tr><td>D</td></tr></tbody></table>",
            &mut w,
        );
        assert!(result.contains("#silkprint-headed(table("), "got: {result}");
        assert!(result.contains("[#strong[H];]"), "got: {result}");
        assert!(result.contains("[D]"), "got: {result}");
    }

    #[test]
    fn test_image_with_width() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<img src=\"logo.png\" width=\"200\">", &mut w);
        assert!(result.contains("image(\"logo.png\""), "got: {result}");
        assert!(result.contains("width: 200pt"), "got: {result}");
    }

    #[test]
    fn test_image_percentage_width() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<img src=\"wide.png\" width=\"80%\">", &mut w);
        assert!(result.contains("width: 80%"), "got: {result}");
    }

    #[test]
    fn test_image_default_width() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<img src=\"photo.jpg\">", &mut w);
        // No explicit width attr → image uses natural size (no width param)
        assert!(!result.contains("width:"), "got: {result}");
        assert!(result.contains("image(\"photo.jpg\")"), "got: {result}");
        // Its address is no caption.
        assert!(!result.contains("caption"), "got: {result}");
    }

    #[test]
    fn test_remote_image_placeholder() {
        let mut w = WarningCollector::new();
        let result = emit_html_block(
            "<img src=\"https://example.com/img.png\" alt=\"Badge\">",
            &mut w,
        );
        assert!(result.contains("Badge"), "got: {result}");
        assert!(!result.contains("image("), "got: {result}");
    }

    #[test]
    fn test_link() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<a href=\"https://example.com\">Click</a>", &mut w);
        assert!(
            result.contains("#link(\"https://example.com\")[Click]"),
            "got: {result}"
        );
    }

    #[test]
    fn test_strong() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<strong>bold</strong>", &mut w);
        assert!(result.contains("#strong[bold];"), "got: {result}");
    }

    #[test]
    fn test_bold_tag() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<b>bold</b>", &mut w);
        assert!(result.contains("#strong[bold];"), "got: {result}");
    }

    #[test]
    fn test_emphasis() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<em>italic</em>", &mut w);
        assert!(result.contains("#emph[italic];"), "got: {result}");
    }

    #[test]
    fn test_inline_code() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<code>foo</code>", &mut w);
        assert!(result.contains("`foo`"), "got: {result}");
    }

    #[test]
    fn test_sub_sup() {
        let mut w = WarningCollector::new();
        let sub = emit_html_inline("<sub>2</sub>", &mut w);
        let sup = emit_html_inline("<sup>n</sup>", &mut w);
        assert!(sub.contains("#sub[2]"), "got: {sub}");
        assert!(sup.contains("#super[n]"), "got: {sup}");
    }

    #[test]
    fn details_show_their_summary_and_content() {
        let mut w = WarningCollector::new();
        let result = emit_html_block(
            "<details><summary>More</summary><p>Hidden</p></details>",
            &mut w,
        );
        assert_eq!(result, "\n#strong[More];\n\n\nHidden\n\n");
        assert!(w.is_empty(), "{:?}", w.warnings());
    }

    #[test]
    fn test_br() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("before<br>after", &mut w);
        assert!(result.contains("#linebreak()"), "got: {result}");
    }

    #[test]
    fn test_br_self_closing() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("before<br/>after", &mut w);
        assert!(result.contains("#linebreak()"), "got: {result}");
    }

    #[test]
    fn test_hr() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<hr>", &mut w);
        assert!(result.contains("#silkprint-rule\n"), "got: {result}");
    }

    #[test]
    fn test_unordered_list() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<ul><li>Alpha</li><li>Beta</li></ul>", &mut w);
        assert!(result.contains("#list(\n  [Alpha],"), "got: {result}");
        assert!(result.contains("  [Beta],"), "got: {result}");
    }

    #[test]
    fn test_ordered_list() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<ol><li>One</li><li>Two</li></ol>", &mut w);
        assert!(result.contains("#enum(\n  [One],"), "got: {result}");
        assert!(result.contains("  [Two],"), "got: {result}");
    }

    #[test]
    fn test_span_transparent() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<span>hello</span>", &mut w);
        assert!(result.contains("hello"), "got: {result}");
        assert!(w.is_empty());
    }

    #[test]
    fn test_div_with_alignment() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<div align=\"center\">Centered</div>", &mut w);
        assert!(result.contains("#align(center)"), "got: {result}");
        assert!(result.contains("Centered"), "got: {result}");
    }

    #[test]
    fn test_unknown_tag_warns() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<marquee>scroll</marquee>", &mut w);
        assert!(result.contains("scroll"), "got: {result}");
        assert!(!w.is_empty());
        let warning = &w.warnings()[0];
        assert!(
            matches!(warning, SilkprintWarning::UnsupportedHtmlTag { tag } if tag == "marquee"),
            "got: {warning:?}"
        );
    }

    #[test]
    fn test_nested_inline() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<strong><em>bold italic</em></strong>", &mut w);
        assert!(
            result.contains("#strong[#emph[bold italic];];"),
            "got: {result}"
        );
    }

    #[test]
    fn test_p_alignment() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<p align=\"right\">Right text</p>", &mut w);
        assert!(result.contains("#align(right)"), "got: {result}");
        assert!(result.contains("Right text"), "got: {result}");
    }

    #[test]
    fn test_image_px_width() {
        let mut w = WarningCollector::new();
        let result = emit_html_block("<img src=\"icon.png\" width=\"32px\">", &mut w);
        assert!(result.contains("width: 32pt"), "got: {result}");
    }

    #[test]
    fn test_empty_html() {
        let mut w = WarningCollector::new();
        let block = emit_html_block("", &mut w);
        let inline = emit_html_inline("", &mut w);
        assert!(block.is_empty() || block.trim().is_empty(), "got: {block}");
        assert!(
            inline.is_empty() || inline.trim().is_empty(),
            "got: {inline}"
        );
    }

    #[test]
    fn table_cells_stay_in_their_columns() {
        let mut w = WarningCollector::new();
        let result = emit_html_block(
            "<table><tr><th rowspan=2>Name<th colspan=2>Size<tr><th>W<th>H\
             <tr><td>only one<tr><td>a<td>1<td>2</table>",
            &mut w,
        );
        for cell in [
            "#silkprint-headed(table(\n  columns: 3,",
            "table.cell(x: 0, y: 0, rowspan: 2)[#strong[Name];]",
            "table.cell(x: 1, y: 0, colspan: 2)[#strong[Size];]",
            "table.cell(x: 2, y: 1)[#strong[H];]",
            "table.cell(x: 0, y: 3)[a]",
            "table.cell(x: 2, y: 3)[2]",
        ] {
            assert!(result.contains(cell), "{cell} in {result}");
        }
        // This header reaches into the row below, so it can't be repeated.
        assert!(!result.contains("table.header("), "{result}");
        // Without headings, the first row is a row like the others.
        let result = emit_html_block("<table><tr><td>a<tr><td>b</table>", &mut w);
        assert!(result.starts_with("\n#table("), "{result}");
    }

    #[test]
    fn everyday_tags_keep_their_meaning() {
        let mut w = WarningCollector::new();
        for (html, expected) in [
            ("<s>a</s><del>b</del>", "#strike[a];#strike[b];"),
            ("<ins>a</ins>", "#underline[a];"),
            ("<mark>a</mark>", "#highlight[a];"),
            ("<small>a</small><abbr>b</abbr>", "ab"),
            ("<style>a{}</style>b", "b"),
        ] {
            assert_eq!(emit_html_inline(html, &mut w), expected);
        }
        assert_eq!(
            emit_html_inline("<kbd>C</kbd>", &mut w),
            emit_html_inline("<code>C</code>", &mut w)
        );
        let result = emit_html_block("<center>a</center><blockquote>b</blockquote>", &mut w);
        assert!(result.contains("#align(center)[a]"), "{result}");
        assert!(result.contains("#quote(block: true)[b]"), "{result}");
        let result = emit_html_block("<p>a</p><p>b</p>", &mut w);
        assert!(result.contains("a\n\n\nb"), "{result:?}");
        assert!(w.warnings().is_empty());
    }

    #[test]
    fn definition_lists_pair_terms_with_meanings() {
        let mut w = WarningCollector::new();
        let html =
            "<dl><dt>a<dd>one<dd>two<div><dt>b<dt>c<dd>three<dl><dt>d<dd>four</dl></div></dl>";
        let result = emit_html_block(html, &mut w);
        for item in [
            "terms.item([#silkprint-term[a]], [one\n\ntwo]),",
            "terms.item([#silkprint-term[b, c]], [three",
            "terms.item([#silkprint-term[d]], [four]),",
        ] {
            assert!(result.contains(item), "{item} in {result}");
        }
        assert_eq!(result.matches("four").count(), 1);
    }

    #[test]
    fn test_table_aligned_cells() {
        let mut w = WarningCollector::new();
        let result = emit_html_block(
            "<table><tr><td align=\"right\">R</td><td>L</td></tr></table>",
            &mut w,
        );
        assert!(result.contains("#align(right)"), "got: {result}");
        assert!(result.contains("[L]"), "got: {result}");
    }

    #[test]
    fn test_code_cannot_escape_its_backticks() {
        let mut w = WarningCollector::new();
        let result = emit_html_inline("<code>`#read(\"x\")`</code>", &mut w);
        assert_eq!(result, "#raw(\"`#read(\\\"x\\\")`\");");
    }

    #[test]
    fn test_image_width_is_only_ever_a_number() {
        let mut w = WarningCollector::new();
        for width in ["read(1)%", "1.2.3", "", "%", "px", "-5", "auto", "0", "nan"] {
            let html = format!("<img src=\"logo.png\" width=\"{width}\">");
            let result = emit_html_block(&html, &mut w);
            assert!(!result.contains("width"), "{width}: {result}");
        }
    }
}
