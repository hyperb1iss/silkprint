//! Reads Mermaid flowcharts and writes them again, one arrow per line.
//!
//! The renderer's own parser takes an apostrophe for a quote, the dash in
//! `my-node` for an arrow, and loses nodes in `A -->|yes| B --> C`, all without
//! an error. It has no trouble with single arrows between plain names, so that
//! is what it gets. Labels travel as placeholders, and [`Flowchart::restore`]
//! puts them back into its graph.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

#[cfg(target_arch = "wasm32")]
use mermaid_wasm as mermaid_rs_renderer;

use mermaid_rs_renderer::Graph;
use mermaid_rs_renderer::ir::{EdgeStyleOverride, NodeShape};

/// How far to look for the end of a label.
const MAX_LABEL: usize = 4096;

/// Lines that say something about nodes without drawing any.
const STYLES: &[&str] = &["class", "style"];
const REMARKS: &[&str] = &["accTitle", "accDescr", "title"];

/// Nodes that look like the end of an arrow to the renderer.
const HEADS: &[&str] = &["x", "o"];

/// What the renderer doesn't take for a node, some of it in any case.
const KEYWORDS: &[&str] = &[
    "acc",
    "class",
    "click",
    "direction",
    "end",
    "flowchart",
    "graph",
    "link",
    "style",
    "subgraph",
    "title",
];

pub struct Flowchart {
    pub source: String,
    labels: Vec<String>,
    /// The real names of nodes that had to be renamed.
    names: HashMap<String, String>,
    /// Labels in single circles, which the renderer takes for double ones.
    circles: HashSet<usize>,
    hidden: Vec<usize>,
}

impl Flowchart {
    /// The same chart, written plainly. `None` if it is another kind of
    /// diagram.
    pub fn read(source: &str) -> Option<Self> {
        let (mut out, rest) = header(source)?;
        let mut reader = Reader {
            rest,
            ..Reader::default()
        };
        while reader.statement() {}
        out.push_str(&reader.out);
        Some(Self {
            source: out,
            labels: reader.labels,
            circles: reader.circles,
            names: reader
                .aliases
                .into_iter()
                .map(|(name, alias)| (alias, name.to_string()))
                .collect(),
            hidden: reader.hidden,
        })
    }

    /// Put the labels where their placeholders ended up.
    pub fn restore(&self, graph: &mut Graph) {
        for node in graph.nodes.values_mut() {
            if let Some(number) = placeholder_number(&node.label)
                && let Some(label) = self.labels.get(number)
            {
                node.label.clone_from(label);
                if self.circles.contains(&number) {
                    node.shape = NodeShape::Circle;
                }
            } else if node.label == node.id
                && let Some(name) = self.names.get(&node.id)
            {
                node.label.clone_from(name);
            }
        }
        for edge in &mut graph.edges {
            let label = edge.label.as_deref().and_then(|it| self.label(it));
            if let Some(label) = label {
                edge.label = Some(label.clone());
            }
        }
        for group in &mut graph.subgraphs {
            if let Some(label) = self.label(&group.label) {
                group.label.clone_from(label);
            }
        }
        for edge in &self.hidden {
            let style = graph.edge_styles.entry(*edge).or_default();
            *style = EdgeStyleOverride {
                stroke: Some("none".to_string()),
                ..EdgeStyleOverride::default()
            };
        }
    }

    fn label(&self, placeholder: &str) -> Option<&String> {
        self.labels.get(placeholder_number(placeholder)?)
    }
}

const PLACEHOLDER: &str = "silkprint0label";

fn placeholder_number(text: &str) -> Option<usize> {
    text.strip_prefix(PLACEHOLDER)?.parse().ok()
}

/// Everything up to the first statement, and what follows.
fn header(source: &str) -> Option<(String, &str)> {
    let mut rest = source;
    let mut in_front_matter = false;
    loop {
        let line = rest.split_inclusive('\n').next()?;
        let text = line.trim();
        if text == "---" {
            in_front_matter = !in_front_matter;
        } else if !in_front_matter && !text.is_empty() && !text.starts_with("%%") {
            break;
        }
        rest = &rest[line.len()..];
    }
    let before = &source[..source.len() - rest.len()];
    let after = rest.trim_start();
    let kinds = ["flowchart-elk", "flowchart", "graph"];
    let after = kinds.iter().find_map(|kind| after.strip_prefix(kind))?;
    if after.starts_with(is_name_char) {
        return None;
    }
    let after = after.trim_start_matches([' ', '\t']);
    let end = after
        .find(|ch: char| !(ch.is_ascii_alphabetic() || matches!(ch, '<' | '>' | '^')))
        .unwrap_or(after.len());
    let direction = match &after[..end] {
        "LR" | ">" => "LR",
        "RL" | "<" => "RL",
        "BT" | "^" => "BT",
        _ => "TB",
    };
    Some((format!("{before}flowchart {direction}\n"), &after[end..]))
}

fn is_name_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Nodes joined by `&`, as they are written the first time and after that.
struct Nodes {
    first: Vec<String>,
    again: Vec<String>,
}

#[derive(Default)]
struct Reader<'a> {
    rest: &'a str,
    out: String,
    labels: Vec<String>,
    aliases: HashMap<&'a str, String>,
    taken: HashSet<String>,
    circles: HashSet<usize>,
    edges: usize,
    hidden: Vec<usize>,
    edge_names: HashSet<&'a str>,
    groups: usize,
}

impl<'a> Reader<'a> {
    /// Copy the next statement. Returns `false` at the end.
    fn statement(&mut self) -> bool {
        self.rest = self
            .rest
            .trim_start_matches(|ch: char| ch.is_whitespace() || ch == ';');
        if self.rest.is_empty() {
            return false;
        }
        if self.rest.starts_with("%%") {
            self.line();
            return true;
        }
        let word = self.rest.split(|ch| !is_name_char(ch)).next().unwrap_or("");
        let after = &self.rest[word.len()..];
        let stands_alone = after.is_empty() || after.starts_with([' ', '\t', '\r', '\n', ';']);
        match word {
            "end" if stands_alone => {
                self.rest = after;
                self.out.push_str("end\n");
            }
            "subgraph" if stands_alone => {
                self.rest = after;
                self.group();
            }
            "direction" | "classDef" | "linkStyle" if stands_alone => {
                let settings = self.settings();
                let _ = writeln!(self.out, "{settings}");
            }
            // Nothing on paper can be clicked.
            "click" if stands_alone => {
                self.settings();
            }
            _ if STYLES.contains(&word) && stands_alone => self.style(word),
            _ if REMARKS.contains(&word) && (stands_alone || after.starts_with(':')) => {
                self.remark();
            }
            _ => self.nodes_and_arrows(),
        }
        true
    }

    /// Take what is left of the line.
    fn line(&mut self) -> &'a str {
        let end = self.rest.find('\n').unwrap_or(self.rest.len());
        let (line, rest) = self.rest.split_at(end);
        self.rest = rest;
        line.trim()
    }

    /// Take the rest of a statement that isn't made of nodes. It ends with the
    /// line, or with a semicolon that isn't quoted.
    fn settings(&mut self) -> &'a str {
        let mut is_quoted = false;
        let end = self.rest.find(|ch: char| {
            is_quoted ^= ch == '"';
            ch == '\n' || (ch == ';' && !is_quoted)
        });
        let (settings, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        settings.trim()
    }

    fn skip_blanks(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t']);
    }

    /// Descriptions for screen readers, which may span lines in braces.
    fn remark(&mut self) {
        let line = self.line();
        if line.ends_with('{') {
            self.rest = self.rest.split_once('}').map_or("", |(_, rest)| rest);
        }
    }

    /// `style my-node fill:#fff` names nodes that may have other names now.
    fn style(&mut self, word: &str) {
        self.rest = &self.rest[word.len()..];
        self.skip_blanks();
        let end = self.rest.find(char::is_whitespace);
        let (names, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        let names: Vec<String> = names.split(',').map(|name| self.alias(name)).collect();
        let settings = self.settings();
        let _ = writeln!(self.out, "{word} {} {settings}", names.join(","));
    }

    /// `subgraph id [title]`, or either of them alone.
    fn group(&mut self) {
        self.skip_blanks();
        let start = self.rest;
        let name = self.name();
        self.skip_blanks();
        let title = if name.is_empty() {
            None
        } else if self.rest.starts_with('[') {
            self.brackets().map(|(text, _, _)| text)
        } else {
            let is_all = self.rest.is_empty() || self.rest.starts_with(['\r', '\n', ';']);
            is_all.then_some(name)
        };
        let (alias, title) = if let Some(title) = title {
            (self.alias(name), title)
        } else {
            self.rest = start;
            let line = self.line();
            self.groups += 1;
            let alias = format!("silkprint0group{}", self.groups);
            (alias, line.trim_end_matches(';'))
        };
        let label = self.placeholder(title);
        let _ = writeln!(self.out, "subgraph {alias} [\"{label}\"]");
    }

    fn nodes_and_arrows(&mut self) {
        let start = self.rest;
        let before = (self.out.len(), self.edges, self.hidden.len());
        if self.chain().is_none() {
            // Nothing we know, but the renderer might.
            self.rest = start;
            self.out.truncate(before.0);
            self.edges = before.1;
            self.hidden.truncate(before.2);
            let line = self.line();
            let _ = writeln!(self.out, "{line}");
        }
    }

    /// `A --> B & C -->|label| D`
    fn chain(&mut self) -> Option<()> {
        let mut left = self.nodes()?;
        let mut is_alone = true;
        loop {
            self.skip_blanks();
            self.edge_name();
            let Some(arrow) = self.arrow() else {
                break;
            };
            self.rest = self.rest.trim_start();
            let right = self.nodes()?;
            let count = left.first.len() * right.first.len();
            if arrow.is_hidden {
                self.hidden.extend(self.edges..self.edges + count);
            }
            self.edges += count;
            let (from, to) = (left.first.join(" & "), right.first.join(" & "));
            let _ = writeln!(self.out, "{from} {} {to}", arrow.text);
            left = Nodes {
                first: right.again.clone(),
                ..right
            };
            is_alone = false;
        }
        let is_over = self.rest.is_empty()
            || self.rest.starts_with(['\r', '\n', ';'])
            || self.rest.starts_with("%%");
        if is_over && is_alone {
            let _ = writeln!(self.out, "{}", left.first.join("\n"));
        }
        is_over.then_some(())
    }

    /// `e1@` in front of an arrow names it, which only matters for animation.
    fn edge_name(&mut self) {
        let end = self.rest.find(|ch| !is_name_char(ch)).unwrap_or(0);
        let (name, rest) = self.rest.split_at(end);
        if let Some(rest) = rest.strip_prefix('@')
            && end > 0
            && !rest.starts_with('{')
        {
            self.edge_names.insert(name);
            self.rest = rest;
        }
    }

    fn nodes(&mut self) -> Option<Nodes> {
        let (first, again) = self.node()?;
        let mut nodes = Nodes {
            first: vec![first],
            again: vec![again],
        };
        loop {
            let blanks = self.rest;
            self.skip_blanks();
            let Some(rest) = self.rest.strip_prefix('&') else {
                self.rest = blanks;
                return Some(nodes);
            };
            self.rest = rest.trim_start();
            let (first, again) = self.node()?;
            nodes.first.push(first);
            nodes.again.push(again);
        }
    }

    /// A node with its label, and its name alone.
    fn node(&mut self) -> Option<(String, String)> {
        let name = self.name();
        if name.is_empty() {
            return None;
        }
        if self.edge_names.contains(name) && self.rest.starts_with("@{") {
            self.attributes()?;
            return Some((String::new(), String::new()));
        }
        let alias = self.alias(name);
        let shape = if self.rest.starts_with("@{") {
            let (shape, label) = self.attributes()?;
            let (open, close) = shape_brackets(shape);
            Some((label.unwrap_or(name), open, close))
        } else if self.rest.starts_with(['[', '(', '{', '>']) {
            let (label, open, close) = self.brackets()?;
            if self.rest.starts_with("@{") {
                let (shape, other) = self.attributes()?;
                let (open, close) = shape_brackets(shape);
                Some((other.unwrap_or(label), open, close))
            } else {
                Some((label, open, close))
            }
        } else {
            None
        };
        let mut first = alias.clone();
        if let Some((label, open, close)) = shape {
            // Without quotes: in `[\"`, the renderer would see an escaped one.
            if open == "((" {
                self.circles.insert(self.labels.len());
            }
            let label = self.placeholder(label);
            let _ = write!(first, "{open}{label}{close}");
        }
        while let Some(rest) = self.rest.strip_prefix(":::") {
            let is_part = |ch: char| is_name_char(ch) || ch == '-';
            let end = rest.find(|ch| !is_part(ch)).unwrap_or(rest.len());
            let _ = writeln!(self.out, "class {alias} {}", &rest[..end]);
            self.rest = &rest[end..];
        }
        Some((first, alias))
    }

    /// Everything a node's name can hold, up to an arrow, a bracket, or a
    /// blank.
    fn name(&mut self) -> &'a str {
        let mut chars = self.rest.char_indices().peekable();
        let mut end = self.rest.len();
        while let Some((idx, ch)) = chars.next() {
            let next = chars.peek().map(|(_, ch)| *ch);
            let goes_on = match ch {
                '-' => next
                    .is_some_and(|next| !matches!(next, '-' | '.' | '>') && !next.is_whitespace()),
                '=' => next.is_some_and(|next| next != '=' && !next.is_whitespace()),
                ':' => !self.rest[idx..].starts_with(":::"),
                '%' => next != Some('%'),
                '.' | '/' | '\\' | '#' | '$' | '*' | '+' | '!' | '?' | ',' | '\'' | '`' => true,
                _ => is_name_char(ch) || !(ch.is_ascii() || ch.is_whitespace()),
            };
            if !goes_on {
                end = idx;
                break;
            }
        }
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        name
    }

    /// The name to use for a node, with nothing in it that looks like more.
    fn alias(&mut self, name: &'a str) -> String {
        if let Some(alias) = self.aliases.get(name) {
            return alias.clone();
        }
        let plain: String = name
            .chars()
            .map(|ch| if is_name_char(ch) { ch } else { '_' })
            .collect();
        let start = plain.to_ascii_lowercase();
        let is_taken =
            HEADS.contains(&start.as_str()) || KEYWORDS.iter().any(|word| start.starts_with(word));
        let plain = if is_taken {
            format!("n_{plain}")
        } else {
            plain
        };
        let mut alias = plain.clone();
        let mut count = 1;
        while !self.taken.insert(alias.clone()) {
            count += 1;
            alias = format!("{plain}_{count}");
        }
        self.aliases.insert(name, alias.clone());
        alias
    }

    fn placeholder(&mut self, label: &str) -> String {
        self.labels.push(clean(label));
        format!("{PLACEHOLDER}{}", self.labels.len() - 1)
    }

    /// The text in the brackets that come next, and the brackets themselves.
    fn brackets(&mut self) -> Option<(&'a str, &'static str, &'static str)> {
        const SHAPES: &[(&str, &str)] = &[
            ("(((", ")))"),
            ("((", "))"),
            ("([", "])"),
            ("(", ")"),
            ("[[", "]]"),
            ("[(", ")]"),
            ("[/", "/]"),
            ("[/", "\\]"),
            ("[\\", "\\]"),
            ("[\\", "/]"),
            ("[", "]"),
            ("{{", "}}"),
            ("{", "}"),
            (">", "]"),
        ];
        let end = closing(self.rest, true).or_else(|| closing(self.rest, false))?;
        let (whole, rest) = self.rest.split_at(end);
        let (inner, open, close) = SHAPES.iter().find_map(|(open, close)| {
            let inner = whole.strip_prefix(open)?.strip_suffix(close)?;
            Some((inner, *open, *close))
        })?;
        self.rest = rest;
        Some((inner, open, close))
    }

    /// The shape and the label in `@{ shape: rounded, label: "Hi" }`.
    fn attributes(&mut self) -> Option<(&'a str, Option<&'a str>)> {
        let braces = self.rest.strip_prefix('@')?;
        let end = closing(braces, true)?;
        let inner = &braces[1..end - 1];
        self.rest = &braces[end..];
        let value = |key: &str| {
            let (_, value) = inner.split_once(key)?;
            let value = value.trim_start();
            for quote in ['"', '\''] {
                if let Some(quoted) = value.strip_prefix(quote) {
                    return quoted.split(quote).next();
                }
            }
            Some(value.split([',', '\n']).next()?.trim())
        };
        Some((value("shape:").unwrap_or("rect"), value("label:")))
    }

    fn arrow(&mut self) -> Option<Arrow> {
        let start = self.rest;
        let tail = ["<", "x", "o"]
            .into_iter()
            .find(|tail| {
                let after = start.strip_prefix(tail);
                after.is_some_and(|it| ["--", "==", "-."].iter().any(|line| it.starts_with(line)))
            })
            .unwrap_or("");
        let body = &start[tail.len()..];
        if body.starts_with("~~~") {
            self.rest = body.trim_start_matches('~');
            return Some(Arrow {
                text: "---".to_string(),
                is_hidden: true,
            });
        }
        let line = Line::ALL
            .into_iter()
            .find(|it| body.starts_with(it.start))?;
        let (head, mut label) = if let Some((head, rest)) = line.end(body) {
            self.rest = rest;
            (head, None)
        } else {
            let text = body.trim_start_matches(line.start).trim_start_matches('.');
            let stop = text.find('\n').unwrap_or(text.len());
            let quoted = text
                .trim_start()
                .strip_prefix('"')
                .and_then(|quoted| quoted.find('"'))
                .map_or(0, |end| text.len() - text.trim_start().len() + end + 2);
            let end = quoted + text.get(quoted..stop)?.find(line.close)?;
            let (head, rest) = line.end(&text[end..])?;
            self.rest = rest;
            (head, Some(&text[..end]))
        };
        let blanks = self.rest;
        self.skip_blanks();
        if let Some(rest) = self.rest.strip_prefix('|') {
            let quoted = rest.strip_prefix('"').and_then(|it| it.find("\"|"));
            let end = quoted.map(|end| end + 2).or_else(|| rest.find('|'))?;
            label = Some(&rest[..end]);
            self.rest = &rest[end + 1..];
        } else {
            self.rest = blanks;
        }
        let mut text = format!("{tail}{}{head}", line.plain);
        if head.is_empty() {
            text.push_str(line.last);
        }
        if let Some(label) = label.filter(|label| !label.trim().is_empty()) {
            let label = self.placeholder(label);
            let _ = write!(text, "|{label}|");
        }
        Some(Arrow {
            text,
            is_hidden: false,
        })
    }
}

struct Arrow {
    text: String,
    is_hidden: bool,
}

/// The three ways to draw an arrow's line.
struct Line {
    start: &'static str,
    /// Where the line goes on after a label.
    close: &'static str,
    plain: &'static str,
    /// What makes it a line when it has no head.
    last: &'static str,
}

impl Line {
    const ALL: [Self; 3] = [
        Self {
            start: "-.",
            close: ".-",
            plain: "-.-",
            last: "",
        },
        Self {
            start: "--",
            close: "--",
            plain: "--",
            last: "-",
        },
        Self {
            start: "==",
            close: "==",
            plain: "==",
            last: "=",
        },
    ];

    /// The arrow's head and what follows, unless a label comes first.
    fn end<'a>(&self, text: &'a str) -> Option<(&'static str, &'a str)> {
        let is_dotted = self.start == "-.";
        let rest = if is_dotted {
            let dots = text.trim_start_matches('-');
            dots.starts_with('.').then_some(())?;
            dots.trim_start_matches('.').strip_prefix('-')?
        } else {
            text.trim_start_matches(&self.start[..1])
        };
        if let Some(after) = rest.strip_prefix('>') {
            return Some((">", after));
        }
        for head in ["x", "o"] {
            if let Some(after) = rest.strip_prefix(head)
                && !after.starts_with(is_name_char)
            {
                return Some((head, after));
            }
        }
        let is_whole = is_dotted || text.len() - rest.len() > 2;
        is_whole.then_some(("", rest))
    }
}

/// Where the bracket that `text` opens with ends, with everything inside it
/// that opens closed again.
fn closing(text: &str, with_quotes: bool) -> Option<usize> {
    let mut depth = 0_usize;
    let mut in_quotes = false;
    for (idx, ch) in text.char_indices().take_while(|(idx, _)| *idx < MAX_LABEL) {
        match ch {
            '"' if with_quotes => in_quotes = !in_quotes,
            _ if in_quotes => {}
            '>' if idx == 0 => depth += 1,
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(idx + ch.len_utf8());
                }
            }
            _ => {}
        }
    }
    None
}

/// The brackets for the names that newer versions of Mermaid give to shapes.
fn shape_brackets(name: &str) -> (&'static str, &'static str) {
    match name {
        "rounded" | "event" => ("(", ")"),
        "stadium" | "pill" | "terminal" => ("([", "])"),
        "diam" | "diamond" | "decision" | "question" => ("{", "}"),
        "hex" | "hexagon" | "prepare" => ("{{", "}}"),
        "cyl" | "cylinder" | "database" | "db" => ("[(", ")]"),
        "circle" | "circ" => ("((", "))"),
        "dbl-circ" | "double-circle" => ("(((", ")))"),
        "subproc" | "subprocess" | "subroutine" | "fr-rect" => ("[[", "]]"),
        "lean-r" | "lean-right" | "in-out" => ("[/", "/]"),
        "lean-l" | "lean-left" | "out-in" => ("[\\", "\\]"),
        "trap-b" | "trapezoid" | "priority" => ("[/", "\\]"),
        "trap-t" | "inv-trapezoid" | "manual" => ("[\\", "/]"),
        "odd" => (">", "]"),
        _ => ("[", "]"),
    }
}

/// A label's text, without quotes, icons, and markup that can't be shown.
fn clean(label: &str) -> String {
    let label = label.trim();
    let unquoted = |label: &'_ str, quote: char| {
        let inner = label.strip_prefix(quote)?.strip_suffix(quote)?;
        Some(inner.trim().to_string())
    };
    let label = unquoted(label, '"').unwrap_or_else(|| label.to_string());
    let label = match unquoted(&label, '`') {
        Some(markdown) => markdown.replace("**", ""),
        None => label,
    };
    let is_icon = |word: &&str| {
        let (family, icon) = word.split_once(':').unwrap_or_default();
        matches!(family, "fa" | "fas" | "far" | "fab" | "fal") && icon.starts_with("fa-")
    };
    let lines: Vec<String> = label
        .lines()
        .map(|line| {
            let words = line.split_whitespace().filter(|word| !is_icon(word));
            words.collect::<Vec<_>>().join(" ")
        })
        .collect();
    entities(&without_tags(&lines.join("<br/>")))
}

/// Drop the tags that style text. Line breaks stay, since they are drawn.
fn without_tags(text: &str) -> String {
    const TAGS: &[&str] = &[
        "b", "i", "u", "s", "em", "strong", "small", "code", "span", "font", "center", "div", "p",
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let (before, tag) = rest.split_at(start);
        out.push_str(before);
        let name = tag[1..].trim_start_matches('/');
        let name = &name[..name.find(|ch| !is_name_char(ch)).unwrap_or(name.len())];
        let end = tag.find('>').filter(|_| {
            let name = name.to_ascii_lowercase();
            TAGS.contains(&name.as_str())
        });
        if let Some(end) = end {
            rest = &tag[end + 1..];
        } else {
            out.push('<');
            rest = &tag[1..];
        }
    }
    out + rest
}

/// Resolve `#quot;`, Mermaid's own way to write `&quot;`, and that as well.
fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(['#', '&']) {
        let (before, entity) = rest.split_at(start);
        out.push_str(before);
        let found = entity[1..].split_once(';').and_then(|(name, after)| {
            let ch = match name.trim_start_matches('#') {
                "quot" => '"',
                "apos" => '\'',
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "nbsp" => '\u{a0}',
                code => char::from_u32(code.parse().ok()?).filter(|ch| !ch.is_control())?,
            };
            Some((ch, after))
        });
        if let Some((ch, after)) = found {
            out.push(ch);
            rest = after;
        } else {
            out.push_str(&entity[..1]);
            rest = &entity[1..];
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    /// Nodes as `id=label` where they differ, and arrows as `A>B[label]`.
    fn drawn(statements: &str) -> String {
        let graph = parse(&format!("flowchart LR\n{statements}\n")).expect(statements);
        let mut nodes: Vec<_> = graph.nodes.values().collect();
        nodes.sort_by_key(|node| graph.node_order.get(&node.id));
        let nodes = nodes.into_iter().map(|node| {
            let label = (node.label != node.id).then(|| format!("={}", node.label));
            node.id.clone() + &label.unwrap_or_default()
        });
        let edges = graph.edges.iter().map(|edge| {
            let label = edge.label.as_ref().map(|label| format!("[{label}]"));
            format!("{}>{}{}", edge.from, edge.to, label.unwrap_or_default())
        });
        nodes.chain(edges).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn chains_keep_every_node_whatever_the_arrows_say() {
        for (source, expected) in [
            (
                "D -->|yes| E[dye] --> F([weave])",
                "D E=dye F=weave D>E[yes] E>F",
            ),
            ("A --> B --go--> C --> D", "A B C D A>B B>C[go] C>D"),
            ("A <--> B <-->|two| C", "A B C A>B B>C[two]"),
            ("A --o B --x C", "A B C A>B B>C"),
            (
                "A -. maybe .-> B ==> C == so ==> D",
                "A B C D A>B[maybe] B>C C>D[so]",
            ),
            ("A-.text.->B---C", "A B C A>B[text] B>C"),
            (
                "A[Go]-->B{Ok?}-->|Yes|C-->D",
                "A=Go B=Ok? C D A>B B>C[Yes] C>D",
            ),
            ("A -- \"to --> be\" --> B --> C", "A B C A>B[to --> be] B>C"),
            ("A -->|\"p | q\"| B", "A B A>B[p | q]"),
            (
                "A & B --> C & D -->|x| E",
                "A B C D E A>C A>D B>C B>D C>E[x] D>E[x]",
            ),
            ("A --> B; B --> C;C-->|z|D;", "A B C D A>B B>C C>D[z]"),
            ("A ----> B -....-> C", "A B C A>B B>C"),
        ] {
            assert_eq!(drawn(source), expected, "{source}");
        }
    }

    #[test]
    fn labels_say_what_they_said() {
        for (source, expected) in [
            (
                "A[don't panic] --> B[it's fine]",
                "A=don't panic B=it's fine A>B",
            ),
            (
                "A[\"a --> b\"] --> B[f(x) = y[0]]",
                "A=a --> b B=f(x) = y[0] A>B",
            ),
            ("A -- it's here --> B", "A B A>B[it's here]"),
            ("A[\"#quot;hi#quot; &amp; #35;1\"]", "A=\"hi\" & #1"),
            ("A[\"`**bold** text`\"]", "A=bold text"),
            ("A[fa:fa-user <b>Bob</b> <br/> here]", "A=Bob <br/> here"),
            ("A[\"one\n   two\"] --> B", "A=one<br/>two B A>B"),
            ("A[5\" pipe] --> B", "A=5\" pipe B A>B"),
            ("A[a < b]", "A=a < b"),
            ("A[First\nsecond] --> B", "A=First<br/>second B A>B"),
        ] {
            assert_eq!(drawn(source), expected, "{source}");
        }
    }

    #[test]
    fn every_shape_works_on_either_side_of_an_arrow() {
        for (open, close, shape) in [
            ("[", "]", "Rectangle"),
            ("(", ")", "RoundRect"),
            ("([", "])", "Stadium"),
            ("[[", "]]", "Subroutine"),
            ("[(", ")]", "Cylinder"),
            ("((", "))", "Circle"),
            ("(((", ")))", "DoubleCircle"),
            ("{", "}", "Diamond"),
            ("{{", "}}", "Hexagon"),
            (">", "]", "Asymmetric"),
            ("[/", "/]", "Parallelogram"),
            ("[\\", "\\]", "ParallelogramAlt"),
            ("[/", "\\]", "Trapezoid"),
            ("[\\", "/]", "TrapezoidAlt"),
        ] {
            let node = |name: &str, label: &str| format!("{name}{open}{label}{close}");
            let (a, b, c) = (node("A", "x y"), node("B", "\"q\""), node("C", "z/w"));
            let source = format!("{a} --> {b} -->|go| {c}\n{}", node("D", "d"));
            assert_eq!(
                drawn(&source),
                "A=x y B=q C=z/w D=d A>B B>C[go]",
                "{source}"
            );
            let graph = parse(&format!("flowchart LR\n{source}")).expect("graph");
            for node in graph.nodes.values() {
                assert_eq!(format!("{:?}", node.shape), shape, "{source}");
            }
        }
    }

    #[test]
    fn names_may_hold_dashes_and_more() {
        for (source, expected) in [
            (
                "my-node --> other-node[Other]",
                "my_node=my-node other_node=Other my_node>other_node",
            ),
            (
                "a.b --> a-b --> a_b",
                "a_b=a.b a_b_2=a-b a_b_3=a_b a_b>a_b_2 a_b_2>a_b_3",
            ),
            ("box-->order", "box order box>order"),
            ("A & B[b] & C", "A B=b C"),
            (
                "Link --> end1 --> click",
                "n_Link=Link n_end1=end1 n_click=click n_Link>n_end1 n_end1>n_click",
            ),
            ("A:::hot --> B:::cold-one -->|x| C", "A B C A>B B>C[x]"),
            ("A e1@--> B\ne1@{ animate: true }", "A B A>B"),
            (
                "A@{ shape: diam, label: \"Ok?\" } --> B@{ shape: cyl }",
                "A=Ok? B A>B",
            ),
            (
                "A[\"x\"]@{ shape: circle } --> B@{ label: 'y, z', shape: diam }",
                "A=x B=y, z A>B",
            ),
            (
                "A --> x & o --> xylem",
                "A n_x=x n_o=o xylem A>n_x A>n_o n_x>xylem n_o>xylem",
            ),
            ("A --> B\nclick B call go() \"tip\"", "A B A>B"),
            (
                "A --> B; click A \"x;y\" \"tip\"; B --> C; style A fill:#fff; C --> D",
                "A B C D A>B B>C C>D",
            ),
            (
                "click A \"x\"; A --> B; classDef hot fill:#f00; B --> C; linkStyle 0 color:red; C --> D",
                "A B C D A>B B>C C>D",
            ),
        ] {
            assert_eq!(drawn(source), expected, "{source}");
        }
        let source = "flowchart LR\nmy-node --> B\nstyle my-node fill:#f00\nclass my-node,B hot\nclassDef hot stroke:#0f0";
        let graph = parse(source).expect("graph");
        assert!(graph.node_styles.contains_key("my_node"));
        assert_eq!(graph.node_classes["my_node"], ["hot"]);
        assert_eq!(graph.node_classes["B"], ["hot"]);
    }

    #[test]
    fn groups_have_titles_and_members() {
        let graph = parse(
            "%% a comment\ngraph TD; A-->B\nsubgraph one [Bob's place]\n direction LR\n C --> D\nend\nsubgraph It's two\n E\nend\nsubgraph api-layer\n F\nend\none --> api-layer\n",
        )
        .expect("graph");
        let titles: Vec<&str> = graph.subgraphs.iter().map(|it| it.label.as_str()).collect();
        assert_eq!(titles, ["Bob's place", "It's two", "api-layer"]);
        assert_eq!(graph.subgraphs[0].nodes, ["C", "D"]);
        assert_eq!(graph.subgraphs[1].nodes, ["E"]);
        let last = graph.edges.last().expect("edge");
        assert_eq!((last.from.as_str(), last.to.as_str()), ("one", "api_layer"));
    }

    #[test]
    fn invisible_arrows_hold_a_place() {
        let graph = parse("flowchart LR\nA --> B ~~~ C\nC --> D").expect("graph");
        assert_eq!(graph.edges.len(), 3);
        let stroke = |edge: usize| graph.edge_styles.get(&edge)?.stroke.as_deref();
        assert_eq!(
            (stroke(0), stroke(1), stroke(2)),
            (None, Some("none"), None)
        );
    }

    #[test]
    fn other_diagrams_are_left_alone() {
        for source in [
            "sequenceDiagram\nA->>B: hi",
            "graphics\nA-->B",
            "",
            "---\ntitle: x\n",
        ] {
            assert!(super::Flowchart::read(source).is_none(), "{source}");
        }
        let themed = "---\ntitle: x\n---\n%%{init: {}}%%\ngraph LR\nA-->B";
        let read = super::Flowchart::read(themed).expect("flowchart").source;
        assert!(read.starts_with("---\ntitle: x\n---\n%%{init: {}}%%\nflowchart LR\n"));
    }

    #[test]
    fn what_makes_no_sense_ends() {
        for source in [
            "A[", "A --", "A -->", "-->", "A[\"", "A@{", "A -->|x", "&", "A &", "subgraph", "%%",
            "A{{{{", "]",
        ] {
            let _ = parse(&format!(
                "flowchart LR\n{source}\n{}",
                "A[\" -- ".repeat(5_000)
            ));
            let _ = parse(&format!("flowchart LR\n{source}"));
        }
    }
}
