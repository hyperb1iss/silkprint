//! The little CSS that changes what a document says.
//!
//! Books made with Calibre and pages exported from Google Docs carry their
//! italics and bold in classes such as `.calibre7`. Only text styling is
//! read; layout is the theme's job.

use std::collections::HashMap;

use scraper::node::Element;

use super::markup::{Align, Style};

/// What a rule says about an element. `None` leaves the inherited value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hint {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    raised: Option<bool>,
    lowered: Option<bool>,
    hidden: Option<bool>,
    /// On lines of its own, whatever the element.
    pub block: Option<bool>,
    pub align: Option<Align>,
}

impl Hint {
    fn declare(&mut self, declarations: &str) {
        for declaration in declarations.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let value = value
                .trim()
                .trim_end_matches("!important")
                .trim_end()
                .to_ascii_lowercase();
            match property.trim().to_ascii_lowercase().as_str() {
                "font-weight" => {
                    self.bold = match value.as_str() {
                        "bold" | "bolder" => Some(true),
                        "normal" | "lighter" => Some(false),
                        _ => value.parse::<u16>().ok().map(|weight| weight >= 600),
                    }
                    .or(self.bold);
                }
                "font-style" => match value.as_str() {
                    "italic" | "oblique" => self.italic = Some(true),
                    "normal" => self.italic = Some(false),
                    _ => {}
                },
                "text-decoration" | "text-decoration-line" => {
                    self.underline = Some(value.contains("underline"));
                    self.strike = Some(value.contains("line-through"));
                }
                "vertical-align" => {
                    self.raised = Some(value == "super" || value == "text-top");
                    self.lowered = Some(value == "sub");
                }
                "display" => {
                    self.hidden = Some(value == "none");
                    let blocks = ["block", "flex", "grid", "table", "list-item"];
                    self.block = Some(blocks.contains(&value.as_str()));
                }
                "visibility" => self.hidden = Some(value == "hidden").or(self.hidden),
                "text-align" => {
                    self.align = match value.as_str() {
                        "left" | "start" => Some(Align::Left),
                        "center" => Some(Align::Center),
                        "right" | "end" => Some(Align::Right),
                        _ => self.align,
                    };
                }
                _ => {}
            }
        }
    }

    /// Lay `other` over this hint.
    fn cover(&mut self, other: Self) {
        self.bold = other.bold.or(self.bold);
        self.italic = other.italic.or(self.italic);
        self.underline = other.underline.or(self.underline);
        self.strike = other.strike.or(self.strike);
        self.raised = other.raised.or(self.raised);
        self.lowered = other.lowered.or(self.lowered);
        self.hidden = other.hidden.or(self.hidden);
        self.block = other.block.or(self.block);
        self.align = other.align.or(self.align);
    }

    /// The style of text inside an element, given the style around it.
    pub fn apply(self, style: Style) -> Style {
        Style {
            bold: self.bold.unwrap_or(style.bold),
            italic: self.italic.unwrap_or(style.italic),
            // Decorations reach into children no matter what those declare.
            underline: self.underline == Some(true) || style.underline,
            strike: self.strike == Some(true) || style.strike,
            sup: self.raised.unwrap_or(style.sup),
            sub: self.lowered.unwrap_or(style.sub),
            mark: style.mark,
        }
    }
}

/// Rules for selectors made of a tag, a class, or a tag with a class.
#[derive(Debug, Clone, Default)]
pub struct Css {
    rules: HashMap<(String, String), Hint>,
    /// Show what the page hides.
    pub reveal: bool,
}

impl Css {
    /// Read a stylesheet. Later sheets win over earlier ones.
    pub fn add(&mut self, sheet: &str) {
        let sheet = without_comments(sheet);
        let mut rest = sheet.as_str();
        while let Some(open) = rest.find('{') {
            // Anything before a `;` is a statement such as `@import`.
            let selectors = rest[..open].rsplit(';').next().unwrap_or_default();
            let body_end = block_end(&rest[open..]);
            let body = &rest[open + 1..open + body_end];
            rest = rest.get(open + body_end + 1..).unwrap_or_default();
            if selectors.trim_start().starts_with('@') {
                continue;
            }
            let mut hint = Hint::default();
            hint.declare(body);
            if hint == Hint::default() {
                continue;
            }
            for selector in selectors.split(',').filter_map(simple_selector) {
                self.rules.entry(selector).or_default().cover(hint);
            }
        }
    }

    /// Everything the rules and the `style` attribute say about an element.
    pub fn hint(&self, element: &Element) -> Hint {
        let mut hint = Hint {
            hidden: element.attr("hidden").map(|_| true),
            ..Hint::default()
        };
        if !self.rules.is_empty() {
            let tag = element.name().to_ascii_lowercase();
            let mut cover = |tag: &str, class: &str| {
                if let Some(rule) = self.rules.get(&(tag.to_string(), class.to_string())) {
                    hint.cover(*rule);
                }
            };
            cover(&tag, "");
            for class in element.classes() {
                cover("", class);
            }
            for class in element.classes() {
                cover(&tag, class);
            }
        }
        if let Some(style) = element.attr("style") {
            let mut inline = Hint::default();
            inline.declare(style);
            hint.cover(inline);
        }
        hint
    }

    /// Whether an element and everything in it stays out of sight.
    pub fn hides(&self, element: &Element) -> bool {
        // Saved while its script was running, a page can say it's hidden.
        !self.reveal
            && !matches!(element.name(), "html" | "body")
            && self.hint(element).hidden == Some(true)
    }
}

fn without_comments(sheet: &str) -> String {
    let mut out = String::with_capacity(sheet.len());
    let mut rest = sheet;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start + 2..]
            .split_once("*/")
            .map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    out
}

/// Index of the brace closing the one `text` starts with, or its length.
fn block_end(text: &str) -> usize {
    let mut level = 0_usize;
    for (idx, byte) in text.bytes().enumerate() {
        match byte {
            b'{' => level += 1,
            b'}' => {
                level = level.saturating_sub(1);
                if level == 0 {
                    return idx;
                }
            }
            _ => {}
        }
    }
    text.len()
}

fn simple_selector(selector: &str) -> Option<(String, String)> {
    let selector = selector.trim();
    let plain = |part: &str| {
        part.chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
    };
    let (tag, class) = selector.split_once('.').unwrap_or((selector, ""));
    (!selector.is_empty() && plain(tag) && plain(class))
        .then(|| (tag.to_ascii_lowercase(), class.to_string()))
}

#[cfg(test)]
mod tests {
    use scraper::Html;

    use super::*;

    fn hint(sheet: &str, html: &str) -> Hint {
        let mut css = Css::default();
        css.add(sheet);
        let fragment = Html::parse_fragment(html);
        let element = fragment
            .root_element()
            .child_elements()
            .next()
            .expect("element")
            .value()
            .clone();
        css.hint(&element)
    }

    #[test]
    fn classes_and_tags_style_text() {
        let sheet = "@charset 'x'; /* .a {} */ @media print { .a { display: none } }
            .a, p.b { font-style: italic } .c > d { font-weight: bold }
            .a { font-weight: 700 !important; color: red }";

        let a = hint(sheet, "<span class='x a'>t</span>");
        assert_eq!((a.italic, a.bold, a.hidden), (Some(true), Some(true), None));
        assert_eq!(hint(sheet, "<p class=b>t</p>").italic, Some(true));
        assert_eq!(hint(sheet, "<div class=b>t</div>"), Hint::default());
    }

    #[test]
    fn the_style_attribute_wins() {
        let hint = hint(
            "i { font-style: italic }",
            "<i style='font-style:normal;text-decoration:underline'>t</i>",
        );
        let style = hint.apply(Style {
            italic: true,
            ..Style::default()
        });

        assert!(!style.italic);
        assert!(style.underline);
    }

    #[test]
    fn broken_sheets_are_survived() {
        for sheet in [
            "{",
            "}",
            "a{b",
            "/*",
            "a{}}}{",
            "@media{a{b:c}",
            ".é{font-weight:bold",
        ] {
            Css::default().add(sheet);
        }
    }
}
