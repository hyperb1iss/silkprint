//! Counts list items and numbered headings the way Word does.

use std::collections::HashMap;

use roxmltree::Node;

use super::styles::{self, Styles};
use super::{attr, child, parse, val};

/// Word has nine list levels.
const LEVELS: usize = 9;

#[derive(Debug, Clone, Default)]
struct Level {
    start: u64,
    format: String,
    /// What precedes the text, such as `%1.%2`.
    pattern: String,
    indent: Option<i64>,
}

#[derive(Debug, Default)]
struct List {
    /// Lists that share this count together.
    counter: String,
    levels: Vec<Level>,
    /// Levels where this list starts over instead of counting on.
    restarts: Vec<usize>,
}

/// The number of one paragraph.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Number {
    pub level: usize,
    /// `None` for bullets.
    pub value: Option<u64>,
    /// The number as Word shows it, for headings.
    pub label: Option<String>,
    /// The bullet is a box to tick.
    pub checked: Option<bool>,
}

#[derive(Debug, Default)]
pub struct Numbering {
    lists: HashMap<String, List>,
    counters: HashMap<String, [Option<u64>; LEVELS]>,
}

impl Numbering {
    pub fn read(source: Option<&str>, styles: &Styles) -> Self {
        let mut numbering = Self::default();
        let Some(document) = source.and_then(|source| parse(source).ok()) else {
            return numbering;
        };
        let root = document.root_element();
        let named = |name: &'static str| {
            root.children()
                .filter(move |node| node.tag_name().name() == name)
        };
        let mut patterns: HashMap<&str, Node<'_, '_>> = HashMap::new();
        for pattern in named("abstractNum") {
            if let Some(id) = attr(pattern, "abstractNumId") {
                patterns.insert(id, pattern);
            }
        }
        let pattern_of = |id: &str| {
            let list = named("num").find(|list| attr(*list, "numId") == Some(id))?;
            patterns.get(val(list, "abstractNumId")?).copied()
        };
        for list in named("num") {
            let (Some(id), Some(counter)) = (attr(list, "numId"), val(list, "abstractNumId"))
            else {
                continue;
            };
            let Some(mut pattern) = patterns.get(counter).copied() else {
                continue;
            };
            // Some lists only point at a list style, which points at the list.
            if let Some(linked) = val(pattern, "numStyleLink")
                .and_then(|style| styles.paragraph(Some(style)).number?.0)
                .and_then(|id| pattern_of(&id))
            {
                pattern = linked;
            }
            let mut levels = read_levels(pattern);
            let mut restarts = Vec::new();
            for change in list
                .children()
                .filter(|node| node.tag_name().name() == "lvlOverride")
            {
                let Some(level) = level_of(change) else {
                    continue;
                };
                if let Some(definition) = child(change, "lvl") {
                    levels[level] = read_level(definition);
                }
                if let Some(start) =
                    val(change, "startOverride").and_then(|start| start.parse::<u64>().ok())
                {
                    levels[level].start = start;
                    restarts.push(level);
                }
            }
            numbering.lists.insert(
                id.to_string(),
                List {
                    counter: counter.to_string(),
                    levels,
                    restarts,
                },
            );
        }
        numbering
    }

    /// How far a list moves its paragraphs in, numbered or not.
    pub fn indent(&self, id: &str, level: usize) -> Option<i64> {
        self.lists.get(id)?.levels[level.min(LEVELS - 1)].indent
    }

    /// Count one more paragraph in a list. `None` when it shows no number.
    pub fn next(&mut self, id: &str, level: usize) -> Option<Number> {
        let list = self.lists.get_mut(id)?;
        let level = level.min(LEVELS - 1);
        let counters = self.counters.entry(list.counter.clone()).or_default();
        if let Some(at) = list.restarts.iter().position(|restart| *restart == level) {
            list.restarts.swap_remove(at);
            counters[level] = None;
        }
        let definition = &list.levels[level];
        let value = match counters[level] {
            Some(value) => value.saturating_add(1),
            None => definition.start,
        };
        counters[level] = Some(value);
        for deeper in &mut counters[level + 1..] {
            *deeper = None;
        }

        let bullet = definition.format == "bullet";
        if definition.format == "none" || definition.pattern.trim().is_empty() {
            return None;
        }
        let checked = match definition.pattern.chars().next() {
            Some('☐' | '\u{f0a8}' | '\u{f06f}' | '\u{f071}') if bullet => Some(false),
            Some('☑' | '☒' | '\u{f0fe}' | '\u{f0fd}') if bullet => Some(true),
            _ => None,
        };
        Some(Number {
            level,
            value: (!bullet).then_some(value),
            label: (!bullet).then(|| label(&list.levels, level, counters)),
            checked,
        })
    }
}

fn level_of(node: Node<'_, '_>) -> Option<usize> {
    let level = attr(node, "ilvl")?.parse().ok()?;
    (level < LEVELS).then_some(level)
}

fn read_levels(pattern: Node<'_, '_>) -> Vec<Level> {
    let mut levels = vec![Level::default(); LEVELS];
    for node in pattern
        .children()
        .filter(|node| node.tag_name().name() == "lvl")
    {
        if let Some(level) = level_of(node) {
            levels[level] = read_level(node);
        }
    }
    levels
}

fn read_level(node: Node<'_, '_>) -> Level {
    Level {
        start: val(node, "start")
            .and_then(|start| start.parse().ok())
            .unwrap_or(0),
        format: val(node, "numFmt").unwrap_or("decimal").to_string(),
        pattern: val(node, "lvlText").unwrap_or_default().to_string(),
        indent: child(node, "pPr")
            .and_then(|settings| child(settings, "ind"))
            .and_then(styles::indent),
    }
}

/// Fill in a pattern such as `%1.%2`.
fn label(levels: &[Level], level: usize, counters: &[Option<u64>; LEVELS]) -> String {
    let mut out = String::new();
    let mut chars = levels[level].pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        let place = chars
            .peek()
            .and_then(|digit| digit.to_digit(10))
            .and_then(|digit| usize::try_from(digit).ok())
            .filter(|digit| ch == '%' && (1..=LEVELS).contains(digit));
        let Some(place) = place else {
            out.push(ch);
            continue;
        };
        chars.next();
        let level = &levels[place - 1];
        let value = counters[place - 1].unwrap_or(level.start);
        out.push_str(&spell(value, &level.format));
    }
    out.trim().to_string()
}

fn spell(value: u64, format: &str) -> String {
    match format {
        "lowerLetter" => letters(value),
        "upperLetter" => letters(value).to_uppercase(),
        "lowerRoman" => roman(value).to_lowercase(),
        "upperRoman" => roman(value),
        "decimalZero" => format!("{value:02}"),
        _ => value.to_string(),
    }
}

/// a to z, then aa to zz, the way Word does it.
fn letters(value: u64) -> String {
    let Some(place) = value.checked_sub(1) else {
        return String::new();
    };
    let letter = u8::try_from(place % 26).map_or('a', |offset| char::from(b'a' + offset));
    let repeat = usize::try_from(place / 26 + 1).unwrap_or(1).min(8);
    String::from(letter).repeat(repeat)
}

fn roman(value: u64) -> String {
    const DIGITS: &[(u64, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if value > 5000 {
        return value.to_string();
    }
    let mut rest = value;
    let mut out = String::new();
    for (size, digit) in DIGITS {
        while rest >= *size {
            out.push_str(digit);
            rest -= size;
        }
    }
    out
}
