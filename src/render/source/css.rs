//! The little CSS that changes what a document says.
//!
//! Books made with Calibre and pages exported from Google Docs carry their
//! italics and bold in classes such as `.calibre7`. Only text styling is
//! read; layout is the theme's job.

use std::collections::{HashMap, HashSet};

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
    /// With the place each has in the sheets, because the last one wins.
    rules: HashMap<(String, String), (usize, Hint)>,
    count: usize,
    /// Classes and ids, as `.name` and `#name`, that the page shows some of the
    /// time: the tab that was clicked last, or a column on wide screens. What
    /// can't be told here counts as shown.
    shown: HashSet<String>,
    /// Show what the page hides.
    pub reveal: bool,
}

impl Css {
    /// Read a stylesheet. Later sheets win over earlier ones.
    pub fn add(&mut self, sheet: &str) {
        let sheet = without_comments(sheet);
        for (selectors, body) in blocks(&sheet) {
            let Some(condition) = selectors.strip_prefix('@') else {
                self.rule(selectors, body, false);
                continue;
            };
            let is_group = ["media", "supports", "container", "layer"]
                .iter()
                .any(|name| condition.starts_with(name));
            if is_group && !condition.contains("print") {
                for (selectors, body) in blocks(body) {
                    self.rule(selectors, body, true);
                }
            }
        }
    }

    fn rule(&mut self, selectors: &str, body: &str, conditional: bool) {
        let mut hint = Hint::default();
        hint.declare(body);
        if hint == Hint::default() {
            return;
        }
        for selector in selectors.split(',') {
            let simple = simple_selector(selector).filter(|_| !conditional);
            if let Some(selector) = simple {
                self.count += 1;
                let rule = self.rules.entry(selector).or_default();
                rule.0 = self.count;
                rule.1.cover(hint);
            } else if hint.hidden == Some(false) {
                self.shown.extend(revealed(selector));
            }
        }
    }

    /// Everything the rules and the `style` attribute say about an element.
    pub fn hint(&self, element: &Element) -> Hint {
        let mut hint = Hint {
            // A browser finds what is hidden until then, and opens it.
            hidden: element
                .attr("hidden")
                .and_then(|until| (until != "until-found").then_some(true)),
            ..Hint::default()
        };
        if !self.rules.is_empty() {
            let tag = element.name().to_ascii_lowercase();
            let rule =
                |tag: &str, class: &str| self.rules.get(&(tag.to_string(), class.to_string()));
            let mut cover = |mut rules: Vec<&(usize, Hint)>| {
                rules.sort_by_key(|(place, _)| *place);
                for (_, rule) in rules {
                    hint.cover(*rule);
                }
            };
            cover(rule(&tag, "").into_iter().collect());
            cover(
                element
                    .classes()
                    .filter_map(|class| rule("", class))
                    .collect(),
            );
            cover(
                element
                    .classes()
                    .filter_map(|class| rule(&tag, class))
                    .collect(),
            );
            let id = element.id().map(|id| format!("#{id}"));
            let mut names = element.classes().map(|class| format!(".{class}")).chain(id);
            if names.any(|name| self.shown.contains(&name)) {
                hint.hidden = None;
            }
        }
        if let Some(style) = element.attr("style") {
            let mut inline = Hint::default();
            inline.declare(style);
            hint.cover(inline);
        }
        hint
    }

    /// Learn from an element that's visible in spite of its class: others with
    /// that class are waiting for their turn, like the tabs that aren't open.
    pub fn notice(&mut self, element: &Element) {
        let hiding = |class: &&str| {
            let rule = self.rules.get(&(String::new(), (*class).to_string()));
            rule.is_some_and(|(_, hint)| hint.hidden == Some(true))
        };
        let toggled: Vec<String> = element
            .classes()
            .filter(hiding)
            .map(|class| format!(".{class}"))
            .collect();
        if !toggled.is_empty() && self.hint(element).hidden != Some(true) {
            self.shown.extend(toggled);
        }
    }

    /// Whether an element and everything in it stays out of sight.
    pub fn hides(&self, element: &Element) -> bool {
        // Saved while its script was running, a page can say it's hidden.
        !self.reveal
            && !matches!(element.name(), "html" | "body")
            && self.hint(element).hidden == Some(true)
    }
}

/// What stands in front of each pair of braces, and what's inside.
fn blocks(sheet: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = sheet;
    std::iter::from_fn(move || {
        let open = rest.find('{')?;
        // Anything before a `;` is a statement such as `@import`.
        let selectors = rest[..open].rsplit(';').next().unwrap_or_default();
        let body_end = open + block_end(&rest[open..]);
        let body = &rest[open + 1..body_end];
        rest = rest.get(body_end + 1..).unwrap_or_default();
        Some((selectors.trim(), body))
    })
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

/// Classes and ids of the elements a selector is about. Hovering doesn't count,
/// since it shows things only for a moment.
fn revealed(selector: &str) -> impl Iterator<Item = String> {
    let element = selector
        .trim()
        .rsplit([' ', '>', '~', '+'])
        .next()
        .filter(|_| !selector.contains(":hover") && !selector.contains(":focus"))
        .unwrap_or_default();
    element.match_indices(['.', '#']).map(|(start, _)| {
        let name = &element[start..];
        let end = name[1..].find([':', '[', '#', '.']);
        name[..end.map_or(name.len(), |end| end + 1)].to_string()
    })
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
