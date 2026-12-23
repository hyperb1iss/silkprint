//! What Word's styles say about a paragraph or a run.

use std::collections::HashMap;

use roxmltree::Node;

use super::super::markup::Style;
use super::{attr, child, parse, val};

/// Styles build on one another. Longer chains than this are loops.
const MAX_CHAIN: usize = 20;

/// The part a paragraph plays, going by its style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Title,
    Heading(u8),
    Quote,
    Code,
    /// An entry in the table of contents.
    Contents,
    /// The heading of the table of contents.
    ContentsTitle,
    /// Ordinary text, even if it builds on a style with another role.
    Text,
}

/// Formatting that styles pass on. `None` leaves the setting to whatever the
/// style builds on.
#[derive(Debug, Clone, Copy, Default)]
pub struct Look {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub mark: Option<bool>,
    pub hidden: Option<bool>,
    pub mono: Option<bool>,
    pub raised: Option<Raised>,
    /// In half points.
    pub size: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Raised {
    No,
    Above,
    Below,
}

impl Look {
    fn read(settings: Node<'_, '_>) -> Self {
        let fonts = child(settings, "rFonts");
        Self {
            bold: toggle(settings, "b"),
            italic: toggle(settings, "i"),
            underline: toggle(settings, "u"),
            strike: toggle(settings, "strike").or(toggle(settings, "dstrike")),
            mark: toggle(settings, "highlight"),
            hidden: toggle(settings, "vanish"),
            mono: fonts.and_then(|fonts| attr(fonts, "ascii")).map(is_mono),
            raised: val(settings, "vertAlign").map(|align| match align {
                "superscript" => Raised::Above,
                "subscript" => Raised::Below,
                _ => Raised::No,
            }),
            size: val(settings, "sz").and_then(|size| size.parse().ok()),
        }
    }

    fn over(self, base: Self) -> Self {
        Self {
            bold: self.bold.or(base.bold),
            italic: self.italic.or(base.italic),
            underline: self.underline.or(base.underline),
            strike: self.strike.or(base.strike),
            mark: self.mark.or(base.mark),
            hidden: self.hidden.or(base.hidden),
            mono: self.mono.or(base.mono),
            raised: self.raised.or(base.raised),
            size: self.size.or(base.size),
        }
    }

    pub fn style(&self) -> Style {
        let on = |setting: Option<bool>| setting == Some(true);
        Style {
            underline: on(self.underline),
            strike: on(self.strike),
            mark: on(self.mark),
            bold: on(self.bold),
            italic: on(self.italic),
            sup: self.raised == Some(Raised::Above),
            sub: self.raised == Some(Raised::Below),
        }
    }
}

/// A switch such as `<w:b/>`, which counts as on unless it says otherwise.
pub fn toggle(settings: Node<'_, '_>, name: &str) -> Option<bool> {
    let value = attr(child(settings, name)?, "val");
    Some(!matches!(value, Some("0" | "false" | "off" | "none")))
}

/// Left indent in twentieths of a point.
pub fn indent(settings: Node<'_, '_>) -> Option<i64> {
    attr(settings, "left")
        .or(attr(settings, "start"))?
        .parse()
        .ok()
}

/// A list a style puts its paragraphs in, and the level when it says so.
pub type NumberRef = (Option<String>, Option<usize>);

#[derive(Debug, Default)]
struct Definition {
    name: String,
    base: Option<String>,
    look: Look,
    outline: Option<u8>,
    number: Option<NumberRef>,
    indent: Option<i64>,
}

#[derive(Debug, Default)]
pub struct ParagraphStyle {
    pub role: Option<Role>,
    pub look: Look,
    pub number: Option<NumberRef>,
    pub indent: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Styles {
    definitions: HashMap<String, Definition>,
    default_paragraph: Option<String>,
    base: Look,
    /// The whole document is set in a typewriter font, so it means nothing.
    ignore_mono: bool,
}

impl Styles {
    pub fn read(source: Option<&str>) -> Self {
        let mut styles = Self::default();
        let Some(document) = source.and_then(|source| parse(source).ok()) else {
            return styles;
        };
        let root = document.root_element();
        if let Some(defaults) = child(root, "docDefaults")
            .and_then(|defaults| child(defaults, "rPrDefault"))
            .and_then(|defaults| child(defaults, "rPr"))
        {
            styles.base = Look::read(defaults);
        }
        for node in root
            .children()
            .filter(|node| node.tag_name().name() == "style")
        {
            let Some(id) = attr(node, "styleId") else {
                continue;
            };
            let paragraph = child(node, "pPr");
            let number = paragraph.and_then(|settings| child(settings, "numPr"));
            let definition = Definition {
                name: val(node, "name").unwrap_or(id).to_lowercase(),
                base: val(node, "basedOn").map(str::to_string),
                look: child(node, "rPr").map(Look::read).unwrap_or_default(),
                outline: paragraph
                    .and_then(|settings| val(settings, "outlineLvl"))
                    .and_then(|level| level.parse().ok()),
                number: number.map(|number| {
                    (
                        val(number, "numId").map(str::to_string),
                        val(number, "ilvl").and_then(|level| level.parse().ok()),
                    )
                }),
                indent: paragraph
                    .and_then(|settings| child(settings, "ind"))
                    .and_then(indent),
            };
            let is_default = matches!(attr(node, "default"), Some("1" | "true" | "on"));
            if is_default && attr(node, "type") == Some("paragraph") {
                styles.default_paragraph = Some(id.to_string());
            }
            styles.definitions.insert(id.to_string(), definition);
        }
        styles.ignore_mono = styles.paragraph(None).look.mono == Some(true);
        if styles.ignore_mono {
            styles.base.mono = None;
        }
        styles
    }

    /// A style and everything it builds on, nearest first.
    fn chain<'a>(&'a self, id: Option<&'a str>) -> impl Iterator<Item = &'a Definition> {
        let mut next = id;
        std::iter::from_fn(move || {
            let definition = self.definitions.get(next?)?;
            next = definition.base.as_deref();
            Some(definition)
        })
        .take(MAX_CHAIN)
    }

    pub fn paragraph(&self, id: Option<&str>) -> ParagraphStyle {
        let id = id.or(self.default_paragraph.as_deref());
        let mut out = ParagraphStyle::default();
        for (depth, definition) in self.chain(id).enumerate() {
            out.look = out.look.over(definition.look);
            out.indent = out.indent.or(definition.indent);
            if out.number.is_none() {
                out.number.clone_from(&definition.number);
            }
            // Subtitles, authors, and dates build on the title for its looks.
            let inherits =
                |role: &Role| !matches!(role, Role::Title | Role::Contents | Role::ContentsTitle);
            out.role = out
                .role
                .or_else(|| role(definition).filter(|role| depth == 0 || inherits(role)));
        }
        // Some programs refer to Word's own styles without defining them.
        if let Some(id) = id
            && !self.definitions.contains_key(id)
        {
            out.role = role_by_name(&id.to_lowercase());
        }
        out.look = out.look.over(self.base);
        self.settle(out.look, &mut out.look);
        out
    }

    /// A run's own formatting on top of its paragraph's.
    pub fn run(&self, settings: Node<'_, '_>, paragraph: &Look) -> Look {
        let mut character = Look::default();
        for definition in self.chain(val(settings, "rStyle")) {
            character = character.over(definition.look);
        }
        let mut look = Look::default();
        let own = Look::read(settings).over(character).over(*paragraph);
        self.settle(own, &mut look);
        look
    }

    fn settle(&self, from: Look, into: &mut Look) {
        *into = from;
        if self.ignore_mono {
            into.mono = None;
        }
    }
}

fn role(definition: &Definition) -> Option<Role> {
    role_by_name(&definition.name).or(match definition.outline {
        Some(level @ 0..=8) => Some(Role::Heading(level + 1)),
        Some(_) => Some(Role::Text),
        None => None,
    })
}

/// Word keeps the English names of its built-in styles in every language.
fn role_by_name(name: &str) -> Option<Role> {
    let name = name.trim();
    let numbered = |prefix: &str| {
        let rest = name.strip_prefix(prefix)?.trim();
        rest.parse::<u8>()
            .ok()
            .filter(|level| (1..=9).contains(level))
    };
    if let Some(level) = numbered("heading") {
        return Some(Role::Heading(level));
    }
    if numbered("toc").is_some() {
        return Some(Role::Contents);
    }
    match name {
        "title" => Some(Role::Title),
        "toc heading" | "tocheading" => Some(Role::ContentsTitle),
        "table of figures" => Some(Role::Contents),
        "quote" | "intense quote" | "block text" | "quotations" | "intensequote" => {
            Some(Role::Quote)
        }
        "html preformatted" | "plain text" | "macro text" | "preformatted text" | "source code"
        | "code" | "code block" => Some(Role::Code),
        _ => None,
    }
}

fn is_mono(font: &str) -> bool {
    const FONTS: &[&str] = &[
        "consolas",
        "courier",
        "menlo",
        "monaco",
        "inconsolata",
        "lucida console",
        "source code",
        "fira code",
        "cascadia code",
        "hack",
        "andale mono",
    ];
    let font = font.to_lowercase();
    FONTS.iter().any(|name| font.starts_with(name))
        || font.split_whitespace().any(|word| word == "mono")
}

/// A character picked from a symbol font, as the character it looks like.
pub fn symbol(node: Node<'_, '_>) -> String {
    const GREEK_SMALL: &str = "αβχδεφγηιϕκλμνοπθρστυϖωξψζ";
    const GREEK_LARGE: &str = "ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟΠΘΡΣΤΥςΩΞΨΖ";
    let Some(code) = attr(node, "char").and_then(|code| u32::from_str_radix(code, 16).ok()) else {
        return String::new();
    };
    let font = attr(node, "font").unwrap_or_default().to_lowercase();
    // Symbol fonts sit in a private range, 0xF000 above their real codes.
    let code = if (0xf000..=0xf0ff).contains(&code) {
        code - 0xf000
    } else {
        code
    };
    let Some(ch) = char::from_u32(code) else {
        return String::new();
    };
    let greek = |letters: &str, first: char| {
        let place = usize::try_from(u32::from(ch) - u32::from(first)).unwrap_or(0);
        letters.chars().nth(place)
    };
    let symbol = if font == "symbol" {
        match ch {
            'a'..='z' => greek(GREEK_SMALL, 'a'),
            'A'..='Z' => greek(GREEK_LARGE, 'A'),
            '\u{b7}' => Some('•'),
            '\u{b3}' => Some('≥'),
            '\u{a3}' => Some('≤'),
            '\u{b9}' => Some('≠'),
            '\u{ae}' => Some('→'),
            '\u{de}' => Some('⇒'),
            '\u{a5}' => Some('∞'),
            '\u{d6}' => Some('√'),
            '\u{e5}' => Some('∑'),
            '\u{f2}' => Some('∫'),
            _ => Some(ch),
        }
    } else if font.starts_with("wingdings") || font.starts_with("webdings") {
        match code {
            0xfc => Some('✓'),
            0xfb => Some('✗'),
            0xfe => Some('☑'),
            0xfd => Some('☒'),
            0xa8 | 0x6f | 0x71 => Some('☐'),
            0xe0 | 0xe8 | 0xf0 => Some('→'),
            0xdf | 0xe7 => Some('←'),
            0xa7 | 0x6e => Some('▪'),
            0x6c | 0x9f => Some('●'),
            0x4a => Some('☺'),
            0x4c => Some('☹'),
            0xd8 => Some('➢'),
            _ => Some('•'),
        }
    } else {
        Some(ch)
    };
    symbol.map(String::from).unwrap_or_default()
}
