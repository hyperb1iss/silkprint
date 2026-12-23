use std::fmt::Write;

use ego_tree::NodeRef;
use scraper::node::{Element, Node};

use crate::render::escape::typst_link_target;
use crate::warnings::{SilkprintWarning, WarningCollector};

use super::{Around, Context, collect_text, emit_children};

pub(super) fn emit(
    node: NodeRef<'_, Node>,
    el: &Element,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) {
    let mut content = String::new();
    emit_children(node, &mut content, around, warnings, Context::Inline);

    // Without an address this is a place to jump to, not a link.
    let href = el.attr("href").unwrap_or("");
    if href.is_empty() {
        out.push_str(&content);
        return;
    }
    let target = around
        .labels
        .target(href)
        .map_or_else(|| typst_link_target(href), Ok);
    match target {
        Ok(target) if content.is_empty() => {
            let _ = write!(out, "#link({target});");
        }
        // Typst can't describe a link to screen readers, and so can't write
        // the PDF, when a list in it splits the paragraph that it's in.
        Ok(target) if has_blocks(node) => {
            let _ = write!(out, "#link({target}, block[{content}]);");
        }
        Ok(target) => {
            let _ = write!(out, "#link({target})[{content}];");
        }
        Err(message) => {
            let mut text = String::new();
            collect_text(node, &mut text);
            warnings.push(SilkprintWarning::LinkValidationFailed {
                target: text,
                message: message.to_string(),
            });
            out.push_str(&content);
        }
    }
}

/// Whether there's something in a link that doesn't fit in a line of text.
fn has_blocks(link: NodeRef<'_, Node>) -> bool {
    link.descendants()
        .filter_map(|node| node.value().as_element())
        .any(|el| {
            matches!(
                el.name(),
                "blockquote"
                    | "details"
                    | "dl"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "hr"
                    | "ol"
                    | "pre"
                    | "table"
                    | "ul"
            )
        })
}
