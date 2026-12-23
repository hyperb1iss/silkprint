use std::fmt::Write;

use scraper::node::Element;
use scraper::{Html, Selector};

use crate::render::escape::{escape_typst_content, escape_typst_string};
use crate::render::image::{self, PictureSize, PreparedImages};

use super::{Context, tags};

pub(crate) fn collect_sources(html: &str) -> Vec<String> {
    if tags::too_deep(html) {
        return Vec::new();
    }
    let document = Html::parse_fragment(html);
    let selector = Selector::parse("img").expect("valid img selector");

    document
        .select(&selector)
        .filter_map(|element| element.value().attr("src"))
        .map(str::to_string)
        .collect()
}

pub(super) fn emit(el: &Element, out: &mut String, images: &PreparedImages, ctx: Context) {
    let src = el.attr("src").unwrap_or("");
    let alt = el.attr("alt").unwrap_or("");
    let title = el.attr("title").unwrap_or("");
    let label = if title.is_empty() { alt } else { title };

    if let Some(typst_path) = images.typst_path(src) {
        let width_arg = width_of(el)
            .map(|width| format!(", width: {width}"))
            .unwrap_or_default();
        let escaped_src = escape_typst_string(typst_path);
        let escaped_label = escape_typst_content(label);

        if matches!(ctx, Context::Inline | Context::TableCell) {
            let _ = write!(out, "#box(image(\"{escaped_src}\"{width_arg}));");
        } else if escaped_label.is_empty() {
            let _ = write!(out, "#figure(image(\"{escaped_src}\"{width_arg}));");
        } else {
            let _ = write!(
                out,
                "#figure(image(\"{escaped_src}\"{width_arg}), caption: [{escaped_label}]);"
            );
        }
    } else {
        emit_placeholder(out, &image::label(label, src), ctx);
    }
}

fn emit_placeholder(out: &mut String, label: &str, ctx: Context) {
    let escaped = escape_typst_content(label);

    if ctx == Context::Block {
        let _ = write!(
            out,
            "#block(width: 80%, inset: 12pt, stroke: 0.5pt + luma(180), radius: 4pt)[#align(center)[#text(size: 0.85em, fill: luma(120))[\\[image: {escaped}\\]]]];"
        );
    } else {
        out.push_str(&escaped);
    }
}

const MAX_IMAGE_PT: u16 = 454;

fn width_of(el: &Element) -> Option<String> {
    match PictureSize::declared(el.attr("width"), None) {
        PictureSize::Share(percent) => Some(format!("{percent}%")),
        PictureSize::Width(px) if px > MAX_IMAGE_PT => Some("80%".to_string()),
        PictureSize::Width(px) => Some(format!("{px}pt")),
        PictureSize::Natural | PictureSize::Height(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::collect_sources;

    #[test]
    fn collects_html_image_sources_from_nested_markup() {
        let html = r#"<div><img src="one.png"><p><img src="two.svg"></p></div>"#;
        let sources = collect_sources(html);
        assert_eq!(sources, vec!["one.png", "two.svg"]);
    }
}
