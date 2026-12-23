use std::fmt::Write;

use ego_tree::NodeRef;
use scraper::node::{Element, Node};

use crate::render::escape::typst_link_target;
use crate::render::image::PreparedImages;
use crate::warnings::{SilkprintWarning, WarningCollector};

use super::{Context, collect_text, emit_children};

pub(super) fn emit(
    node: NodeRef<'_, Node>,
    el: &Element,
    out: &mut String,
    images: &PreparedImages,
    warnings: &mut WarningCollector,
) {
    let mut content = String::new();
    emit_children(node, &mut content, images, warnings, Context::Inline);

    // Without an address this is a place to jump to, not a link.
    let href = el.attr("href").unwrap_or("");
    if href.is_empty() {
        out.push_str(&content);
        return;
    }
    match typst_link_target(href) {
        Ok(target) if content.is_empty() => {
            let _ = write!(out, "#link({target});");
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
