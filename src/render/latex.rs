//! Turns LaTeX math into the Typst math both renderers speak.
//!
//! Documents from anywhere else write formulas in LaTeX. Handed to Typst as
//! they are, most of them fail or come out wrong. Every formula is checked
//! instead: valid Typst passes through, and LaTeX is translated.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;

use comrak::nodes::{AstNode, NodeValue};
use typst::syntax::{SyntaxKind, SyntaxNode, parse_math};

use super::escape::escape_typst_string;
use super::math::{equation, scope};

/// Groups and environments nested deeper than this are not translated.
const MAX_DEPTH: usize = 48;
/// Commands taking each other as their argument, such as `\hat\hat x`.
const MAX_NESTING: usize = 100;
/// Macro calls allowed in one formula.
const MAX_EXPANSIONS: usize = 1000;
/// Tokens a formula may hold once its macros are expanded.
const MAX_TOKENS: usize = 50_000;
/// Tokens moved around for macros in a whole document. Real ones, even books
/// that define hundreds, need a small part of it.
const MAX_MACRO_WORK: usize = 100_000_000;

/// Rewrite every formula in a document as Typst math.
///
/// What can't be translated stays as written, for the renderers to show as
/// source.
pub fn normalize_math<'a>(root: &'a AstNode<'a>) {
    let mut macros = Macros::default();
    for node in root.descendants() {
        let mut data = node.data.borrow_mut();
        let formula = match &mut data.value {
            NodeValue::Math(math) => &mut math.literal,
            NodeValue::CodeBlock(block) if block.info.split_whitespace().next() == Some("math") => {
                &mut block.literal
            }
            _ => continue,
        };
        if let Some(typst) = convert(formula, &mut macros) {
            *formula = typst;
        }
    }
}

/// The Typst for a LaTeX formula. `None` leaves the formula alone, either
/// because it already is Typst or because it can't be translated.
fn convert(source: &str, macros: &mut Macros) -> Option<String> {
    // These have no use in Typst, or parse there and mean something else.
    let marks = ["^{", "_{", "\\\\"];
    let marked = marks.iter().any(|mark| source.contains(mark))
        || source
            .split('\\')
            .skip(1)
            .any(|rest| rest.starts_with(|ch: char| ch.is_ascii_alphabetic()));
    if !marked && is_typst(source) {
        return None;
    }
    translate(source, macros).filter(|typst| is_typst(typst))
}

/// Whether Typst accepts a formula: it parses, runs no code, and every name
/// exists.
fn is_typst(source: &str) -> bool {
    equation(source, true).is_ok() && names_exist(&parse_math(source))
}

fn names_exist(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::MathIdent => scope().get(node.leaf_text()).is_some(),
        SyntaxKind::MathFieldAccess => {
            let path = node.full_text();
            let mut names = path.split('.');
            let first = names.next().and_then(|name| scope().get(name));
            let Some(mut value) = first.map(|binding| binding.read().clone()) else {
                return false;
            };
            names.all(|name| match value.field(name, ()) {
                Ok(field) => {
                    value = field;
                    true
                }
                Err(_) => false,
            })
        }
        // The name of an argument is up to the function that takes it.
        SyntaxKind::Named => node.children().skip(1).all(names_exist),
        _ => node.children().all(names_exist),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// `\name`, or `\` and one other character.
    Command(String),
    Char(char),
    Space,
}

/// `\newcommand` definitions, which hold for the rest of the document.
#[derive(Debug, Default)]
struct Macros {
    /// Arguments and body by name.
    defined: HashMap<String, (usize, Rc<[Token]>)>,
    work: usize,
}

fn tokenize(source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let mut name = String::new();
                while let Some(letter) = chars.next_if(char::is_ascii_alphabetic) {
                    name.push(letter);
                }
                if name.is_empty() {
                    name.extend(chars.next());
                }
                tokens.push(Token::Command(name));
            }
            '%' => while chars.next_if(|ch| *ch != '\n').is_some() {},
            _ if ch.is_whitespace() => {
                if tokens.last() != Some(&Token::Space) {
                    tokens.push(Token::Space);
                }
            }
            _ => tokens.push(Token::Char(ch)),
        }
    }
    tokens
}

fn translate(source: &str, macros: &mut Macros) -> Option<String> {
    let mut tex = Tex {
        tokens: tokenize(source),
        pos: 0,
        depth: 0,
        nesting: 0,
        expansions: MAX_EXPANSIONS,
        macros,
    };
    let out = tex.sequence(Stop::End)?;
    let out = out.trim().trim_end_matches('\\').trim_end().to_string();
    // A dollar sign would end the formula in Markdown and in Typst.
    (!out.contains('$')).then_some(out)
}

/// What ends a run of tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    End,
    Brace,
    Bracket,
    Right,
    /// `&`, `\\`, or `\end`.
    Cell,
}

struct Tex<'m> {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    nesting: usize,
    /// Macro calls still allowed, which stops one that calls itself.
    expansions: usize,
    macros: &'m mut Macros,
}

impl Tex<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        token
    }

    fn skip_space(&mut self) {
        while self.peek() == Some(&Token::Space) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, token: &Token) -> bool {
        self.skip_space();
        let found = self.peek() == Some(token);
        if found {
            self.pos += 1;
        }
        found
    }

    fn eat_char(&mut self, ch: char) -> bool {
        self.eat(&Token::Char(ch))
    }

    /// Everything up to `stop`, which is consumed unless it ends a cell.
    fn sequence(&mut self, stop: Stop) -> Option<String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        loop {
            self.skip_space();
            let Some(token) = self.peek() else {
                if stop == Stop::End {
                    break;
                }
                return None;
            };
            match (token, stop) {
                (Token::Char('}'), Stop::Brace) | (Token::Char(']'), Stop::Bracket) => {
                    self.pos += 1;
                    break;
                }
                (Token::Char('}'), _) => return None,
                (Token::Command(name), Stop::Right) if name == "right" => {
                    self.pos += 1;
                    break;
                }
                (Token::Char('&'), Stop::Cell) => break,
                (Token::Command(name), Stop::Cell) if is_row_end(name) || name == "end" => {
                    break;
                }
                (Token::Char('&'), _) => {
                    self.pos += 1;
                    parts.push("&".to_string());
                }
                (Token::Command(name), _) if is_row_end(name) => {
                    self.pos += 1;
                    self.skip_row_gap();
                    parts.push("\\".to_string());
                }
                _ => {
                    let atom = self.attached()?;
                    if !atom.is_empty() {
                        parts.push(atom);
                    }
                }
            }
        }
        self.depth -= 1;
        if stop == Stop::End {
            unescape_outermost(&mut parts);
        }
        Some(join(&parts))
    }

    /// `\\[2pt]` asks for extra space between rows.
    fn skip_row_gap(&mut self) {
        if self.peek() == Some(&Token::Char('[')) {
            while let Some(token) = self.next() {
                if token == Token::Char(']') {
                    break;
                }
            }
        }
    }

    /// An atom with its primes, superscript, and subscript.
    fn attached(&mut self) -> Option<String> {
        let start = self.peek().cloned();
        let mut atom = if matches!(start, Some(Token::Char('^' | '_' | '\''))) {
            "\"\"".to_string()
        } else {
            self.atom()?
        };
        loop {
            self.skip_space();
            match self.peek() {
                Some(Token::Char('\'')) => {
                    self.pos += 1;
                    atom.push('\'');
                }
                Some(Token::Char(mark @ ('^' | '_'))) => {
                    let mark = *mark;
                    self.pos += 1;
                    let script = self.argument()?;
                    if atom.is_empty() {
                        atom.push_str("\"\"");
                    }
                    let script = if script.is_empty() { "\"\"" } else { &script };
                    let _ = write!(atom, "{mark}({script})");
                }
                Some(Token::Command(name)) if name == "limits" || name == "nolimits" => {
                    self.pos += 1;
                }
                _ => return Some(atom),
            }
        }
    }

    /// A braced group or the single token that stands in for one.
    fn argument(&mut self) -> Option<String> {
        self.skip_space();
        if self.eat_char('{') {
            return self.sequence(Stop::Brace);
        }
        // `\frac12` takes one digit at a time.
        if let Some(Token::Char(ch)) = self.peek()
            && ch.is_ascii_digit()
        {
            let digit = ch.to_string();
            self.pos += 1;
            return Some(digit);
        }
        self.atom()
    }

    /// Text of a braced group, untranslated.
    fn raw_argument(&mut self) -> Option<String> {
        self.skip_space();
        let tokens = self.raw_tokens()?;
        let mut out = String::new();
        for token in tokens {
            match token {
                Token::Char('~') | Token::Space => out.push(' '),
                Token::Char('{' | '}') => {}
                Token::Char(ch) => out.push(ch),
                Token::Command(name) if name.chars().all(|ch| !ch.is_ascii_alphabetic()) => {
                    out.push_str(if name == "," { " " } else { &name });
                }
                Token::Command(_) => {}
            }
        }
        Some(out)
    }

    /// Tokens of a braced group without its braces, or the next token.
    fn raw_tokens(&mut self) -> Option<Vec<Token>> {
        self.skip_space();
        let first = self.next()?;
        if first != Token::Char('{') {
            return Some(vec![first]);
        }
        let start = self.pos;
        let mut level = 1;
        while level > 0 {
            match self.next()? {
                Token::Char('{') => level += 1,
                Token::Char('}') => level -= 1,
                _ => {}
            }
        }
        Some(self.tokens[start..self.pos - 1].to_vec())
    }

    fn atom(&mut self) -> Option<String> {
        if self.nesting >= MAX_NESTING {
            return None;
        }
        self.nesting += 1;
        let atom = self.unguarded_atom();
        self.nesting -= 1;
        atom
    }

    fn unguarded_atom(&mut self) -> Option<String> {
        self.skip_space();
        match self.next()? {
            Token::Char('{') => self.sequence(Stop::Brace),
            Token::Char(ch) if ch.is_ascii_digit() => {
                let mut number = ch.to_string();
                loop {
                    match (self.peek(), self.tokens.get(self.pos + 1)) {
                        (Some(Token::Char(ch)), _) if ch.is_ascii_digit() => number.push(*ch),
                        (Some(Token::Char('.')), Some(Token::Char(next)))
                            if next.is_ascii_digit() =>
                        {
                            number.push('.');
                        }
                        _ => return Some(number),
                    }
                    self.pos += 1;
                }
            }
            // Only a macro's own body may use `#`.
            Token::Char('#') => None,
            Token::Char(ch) => Some(character(ch)),
            Token::Space => Some(String::new()),
            Token::Command(name) => self.command(&name),
        }
    }

    /// An argument that prints something, since Typst functions insist on one.
    fn filled(&mut self) -> Option<String> {
        self.argument().map(|argument| {
            if argument.is_empty() {
                "\"\"".to_string()
            } else {
                argument
            }
        })
    }

    fn call(&mut self, function: &str) -> Option<String> {
        let argument = self.filled()?;
        Some(format!("{function}({argument})"))
    }

    fn command(&mut self, name: &str) -> Option<String> {
        if self.macros.defined.contains_key(name) {
            self.expand(name)?;
            return self.atom();
        }
        if let Some(symbol) = symbol(name) {
            return Some(symbol.to_string());
        }
        if OPERATORS.contains(&name) {
            return Some(name.to_string());
        }
        if let Some((_, function)) = FUNCTIONS.iter().find(|(command, _)| *command == name) {
            return self.call(function);
        }
        match name {
            _ if IGNORED.contains(&name) => Some(String::new()),
            // Layout hints with an argument, and references.
            "color" | "label" | "hspace" | "vspace" | "phantom" | "hphantom" | "vphantom"
            | "require" | "eqref" | "ref" => {
                self.eat_char('*');
                self.raw_tokens()?;
                Some(String::new())
            }
            "newcommand" | "renewcommand" | "providecommand" | "def" | "DeclareMathOperator" => {
                self.define(name)?;
                Some(String::new())
            }
            "ensuremath" | "boxed" | "smash" | "mathbin" | "mathrel" | "mathord" | "mathopen"
            | "mathclose" | "mathinner" | "mathpunct" | "fbox" => self.argument(),
            "textcolor" => {
                self.raw_tokens()?;
                self.argument()
            }
            "begin" => self.environment(),
            _ => self.words(name).or_else(|| self.structure(name)),
        }
    }

    /// Commands whose argument is text rather than math.
    fn words(&mut self, name: &str) -> Option<String> {
        match name {
            // The text around it refers to an equation by this.
            "tag" => {
                let bare = self.eat_char('*');
                let tag = self.raw_argument()?;
                let tag = if bare { tag } else { format!("({tag})") };
                Some(format!("quad {}", quoted(&tag)))
            }
            "text" | "textrm" | "textnormal" | "textsf" | "texttt" | "mbox" | "hbox" => {
                self.raw_argument().map(|text| quoted(&text))
            }
            "textbf" | "textit" | "emph" => {
                let function = if name == "textbf" { "bold" } else { "italic" };
                let text = self.raw_argument()?;
                Some(format!("{function}({})", quoted(&text)))
            }
            "mathrm" | "mathup" => {
                let start = self.pos;
                let text = self.raw_argument()?;
                let word: String = text.split_whitespace().collect();
                if word.chars().count() > 1 && word.chars().all(char::is_alphanumeric) {
                    return Some(quoted(&word));
                }
                self.pos = start;
                self.call("upright")
            }
            "operatorname" => {
                let stacked = self.eat_char('*');
                let word: String = self.raw_argument()?.split_whitespace().collect();
                Some(operator(&word, stacked))
            }
            "argmax" | "argmin" => Some(operator(name, true)),
            _ => None,
        }
    }

    /// Commands that arrange several arguments.
    fn structure(&mut self, name: &str) -> Option<String> {
        Some(match name {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                format!("frac({}, {})", self.filled()?, self.filled()?)
            }
            "binom" | "dbinom" | "tbinom" => {
                format!("binom({}, {})", self.filled()?, self.filled()?)
            }
            "sqrt" if self.eat_char('[') => {
                let degree = self.sequence(Stop::Bracket)?;
                format!("root({degree}, {})", self.filled()?)
            }
            "sqrt" => self.call("sqrt")?,
            "mathbf" => format!("upright(bold({}))", self.filled()?),
            "underbrace" | "overbrace" => {
                let body = self.filled()?;
                let mark = if name == "overbrace" { '^' } else { '_' };
                if self.eat_char(mark) {
                    format!("{name}({body}, {})", self.filled()?)
                } else {
                    format!("{name}({body})")
                }
            }
            "overset" | "stackrel" => {
                let script = self.filled()?;
                format!("limits({})^({script})", self.filled()?)
            }
            "underset" => {
                let script = self.filled()?;
                format!("limits({})_({script})", self.filled()?)
            }
            "xrightarrow" | "xleftarrow" => {
                let below = if self.eat_char('[') {
                    format!("_({})", self.sequence(Stop::Bracket)?)
                } else {
                    String::new()
                };
                let arrow = if name == "xrightarrow" { "⟶" } else { "⟵" };
                format!("limits({arrow}){below}^({})", self.filled()?)
            }
            "left" => {
                let open = self.delimiter()?;
                let body = self.sequence(Stop::Right)?;
                format!("lr({open} {body} {})", self.delimiter()?)
            }
            "middle" => format!("mid({})", self.delimiter()?),
            "pmod" => format!("quad \\( mod {} \\)", self.argument()?),
            "not" => {
                let target = self.atom()?;
                match NEGATED.iter().find(|(plain, _)| *plain == target) {
                    Some((_, negated)) => (*negated).to_string(),
                    None => format!("cancel({target})"),
                }
            }
            "substack" if self.eat_char('{') => {
                let rows = self.sequence(Stop::Brace)?;
                format!("mat(delim: #none, {})", rows.replace(" \\ ", "; "))
            }
            _ => return None,
        })
    }

    fn delimiter(&mut self) -> Option<String> {
        self.skip_space();
        match self.next()? {
            Token::Char('.') => Some(String::new()),
            Token::Char('<') => Some("⟨".to_string()),
            Token::Char('>') => Some("⟩".to_string()),
            // Only a macro's own body may use `#`.
            Token::Char('#') | Token::Space => None,
            Token::Char(ch) => Some(character(ch)),
            Token::Command(name) => symbol(&name).map(str::to_string),
        }
    }

    fn environment(&mut self) -> Option<String> {
        let name = self.raw_argument()?;
        let name = name.trim_end_matches('*');
        if matches!(name, "array" | "alignat" | "alignedat" | "tabular") {
            if self.eat_char('[') {
                self.sequence(Stop::Bracket)?;
            }
            self.raw_tokens()?;
        }
        let mut rows: Vec<Vec<String>> = vec![Vec::new()];
        loop {
            let cell = self.sequence(Stop::Cell)?;
            if let Some(row) = rows.last_mut() {
                row.push(cell);
            }
            match self.next()? {
                Token::Char('&') => {}
                Token::Command(name) if name == "end" => {
                    self.raw_argument()?;
                    break;
                }
                _ => {
                    self.skip_row_gap();
                    rows.push(Vec::new());
                }
            }
        }
        rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
        let grid = |options: &str| {
            let width = rows.iter().map(Vec::len).max().unwrap_or(0);
            let rows: Vec<String> = rows
                .iter()
                .map(|row| {
                    let cells: Vec<&str> = (0..width)
                        .map(|idx| match row.get(idx) {
                            Some(cell) if !cell.is_empty() => cell.as_str(),
                            _ => "\"\"",
                        })
                        .collect();
                    cells.join(", ")
                })
                .collect();
            format!("mat({options}, {})", rows.join("; "))
        };
        Some(match name {
            "pmatrix" => grid("delim: \"(\""),
            "bmatrix" => grid("delim: \"[\""),
            "Bmatrix" => grid("delim: \"{\""),
            "vmatrix" => grid("delim: \"|\""),
            "Vmatrix" => grid("delim: \"||\""),
            "matrix" | "smallmatrix" | "array" => grid("delim: #none"),
            "cases" | "dcases" | "rcases" => {
                let rows: Vec<String> = rows.iter().map(|row| row.join(" & ")).collect();
                format!("cases({})", rows.join(", "))
            }
            "align" | "aligned" | "alignat" | "alignedat" | "split" | "eqnarray" | "gather"
            | "gathered" | "multline" | "equation" | "displaymath" | "math" => {
                // Rows can only line up with `&` at the top of a formula.
                if self.depth > 1 {
                    grid("delim: #none")
                } else {
                    let rows: Vec<String> = rows.iter().map(|row| row.join(" & ")).collect();
                    rows.join(" \\\n")
                }
            }
            _ => return None,
        })
    }

    /// Record a macro: `\newcommand{\x}[1]{..}` or `\def\x#1{..}`.
    fn define(&mut self, kind: &str) -> Option<()> {
        self.eat_char('*');
        let name = self
            .raw_tokens()?
            .into_iter()
            .find_map(|token| match token {
                Token::Command(name) => Some(name),
                _ => None,
            })?;
        let mut arity = 0;
        if kind == "def" {
            while self.eat_char('#') {
                self.next()?;
                arity += 1;
            }
        } else if self.eat_char('[') {
            let Token::Char(digit) = self.next()? else {
                return None;
            };
            arity = usize::try_from(digit.to_digit(10)?).ok()?;
            if !self.eat_char(']') {
                return None;
            }
        }
        let mut body = self.raw_tokens()?;
        if kind == "DeclareMathOperator" {
            body.insert(0, Token::Char('{'));
            body.insert(0, Token::Command("operatorname".to_string()));
            body.push(Token::Char('}'));
        }
        self.macros.defined.insert(name, (arity, body.into()));
        Some(())
    }

    /// Put a macro's body in place of the call just read.
    fn expand(&mut self, name: &str) -> Option<()> {
        let (arity, body) = self.macros.defined.get(name)?.clone();
        let mut arguments = Vec::with_capacity(arity);
        for _ in 0..arity {
            arguments.push(self.raw_tokens()?);
        }
        // Braces keep the body one unit for a script that follows it.
        let mut expanded = vec![Token::Char('{')];
        let mut tokens = body.iter();
        while let Some(token) = tokens.next() {
            if *token != Token::Char('#') {
                expanded.push(token.clone());
                continue;
            }
            let Token::Char(digit) = tokens.next()? else {
                return None;
            };
            let idx = usize::try_from(digit.to_digit(10)?).ok()?;
            let argument = arguments.get(idx.checked_sub(1)?)?;
            if expanded.len() + argument.len() > MAX_TOKENS {
                return None;
            }
            expanded.extend(argument.iter().cloned());
        }
        expanded.push(Token::Char('}'));

        self.expansions = self.expansions.checked_sub(1)?;
        // Copying a token costs more than moving one.
        let work = expanded.len() * 16 + self.tokens.len();
        self.macros.work = self.macros.work.saturating_add(work);
        if self.macros.work > MAX_MACRO_WORK {
            return None;
        }
        self.tokens.drain(..self.pos.min(self.tokens.len()));
        self.pos = 0;
        if self.tokens.len() + expanded.len() > MAX_TOKENS {
            return None;
        }
        self.tokens.splice(..0, expanded);
        Some(())
    }
}

/// Outside of function arguments, punctuation needs no escape and neither do
/// brackets that come in pairs.
fn unescape_outermost(parts: &mut [String]) {
    let mut open = Vec::new();
    let mut balanced = true;
    for part in parts.iter() {
        match part.as_str() {
            "\\(" => open.push("\\)"),
            "\\[" => open.push("\\]"),
            "\\)" | "\\]" => balanced &= open.pop() == Some(part.as_str()),
            _ if part.starts_with("\\)") || part.starts_with("\\]") => {
                balanced &= open.pop().is_some_and(|close| part.starts_with(close));
            }
            _ => {}
        }
    }
    balanced &= open.is_empty();
    for part in parts {
        let plain = match part.get(..2) {
            Some("\\(" | "\\)" | "\\[" | "\\]") => balanced,
            Some("\\," | "\\;" | "\\:") => true,
            _ => false,
        };
        if plain {
            part.remove(0);
        }
    }
}

fn is_row_end(name: &str) -> bool {
    matches!(name, "\\" | "cr" | "newline")
}

/// Blanks between the parts of a formula mean nothing, except next to text.
/// There Typst shows them, and LaTeX doesn't.
fn join(parts: &[String]) -> String {
    let mut out = String::new();
    for part in parts {
        let is_text = out.ends_with('"') || part.starts_with('"');
        // A backslash would escape the quote that comes after it.
        if !(out.is_empty() || is_text && !out.ends_with('\\')) {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", escape_typst_string(text))
}

fn operator(name: &str, stacked: bool) -> String {
    if stacked {
        format!("op({}, limits: #true)", quoted(name))
    } else {
        format!("op({})", quoted(name))
    }
}

/// One character, written so that Typst reads it as itself.
fn character(ch: char) -> String {
    match ch {
        '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | ':' | '/' | '"' | '|' | '&' | '`' | '@' => {
            format!("\\{ch}")
        }
        '~' => String::new(),
        _ if ch.is_ascii() || !ch.is_alphanumeric() => ch.to_string(),
        // Greek belongs to math, other scripts are words.
        '\u{370}'..='\u{3ff}' | '\u{1d400}'..='\u{1d7ff}' => ch.to_string(),
        _ => quoted(&ch.to_string()),
    }
}

/// Commands that only affect layout.
const IGNORED: &[&str] = &[
    "!",
    "/",
    "Big",
    "Bigg",
    "Biggl",
    "Biggm",
    "Biggr",
    "Bigl",
    "Bigm",
    "Bigr",
    "allowbreak",
    "bf",
    "big",
    "bigg",
    "biggl",
    "biggm",
    "biggr",
    "bigl",
    "bigm",
    "bigr",
    "centering",
    "displaystyle",
    "hfill",
    "hline",
    "it",
    "limits",
    "mathstrut",
    "nobreak",
    "noindent",
    "nolimits",
    "nonumber",
    "normalsize",
    "notag",
    "protect",
    "rm",
    "scriptscriptstyle",
    "scriptstyle",
    "strut",
    "textstyle",
];

/// Commands that share their name and look with a Typst operator.
const OPERATORS: &[&str] = &[
    "Pr", "arccos", "arcsin", "arctan", "arg", "cos", "cosh", "cot", "coth", "csc", "deg", "det",
    "dim", "exp", "gcd", "hom", "inf", "ker", "lg", "lim", "liminf", "limsup", "ln", "log", "max",
    "min", "sec", "sin", "sinh", "sup", "tan", "tanh",
];

/// Commands with one argument and the Typst function that does the same.
const FUNCTIONS: &[(&str, &str)] = &[
    ("acute", "acute"),
    ("bar", "macron"),
    ("bcancel", "cancel"),
    ("bm", "bold"),
    ("boldsymbol", "bold"),
    ("breve", "breve"),
    ("cancel", "cancel"),
    ("check", "caron"),
    ("ddot", "dot.double"),
    ("dot", "dot"),
    ("grave", "grave"),
    ("hat", "hat"),
    ("mathbb", "bb"),
    ("mathcal", "cal"),
    ("mathfrak", "frak"),
    ("mathit", "italic"),
    ("mathop", "op"),
    ("mathscr", "scr"),
    ("mathsf", "sans"),
    ("mathtt", "mono"),
    ("overleftarrow", "arrow.l"),
    ("overline", "overline"),
    ("overrightarrow", "arrow"),
    ("tilde", "tilde"),
    ("underline", "underline"),
    ("vec", "arrow"),
    ("widehat", "hat"),
    ("widetilde", "tilde"),
];

/// Relations and their struck-through forms.
const NEGATED: &[(&str, &str)] = &[
    ("=", "≠"),
    ("<", "≮"),
    (">", "≯"),
    ("≤", "≰"),
    ("≥", "≱"),
    ("∈", "∉"),
    ("∋", "∌"),
    ("⊂", "⊄"),
    ("⊃", "⊅"),
    ("⊆", "⊈"),
    ("⊇", "⊉"),
    ("≡", "≢"),
    ("∼", "≁"),
    ("≈", "≉"),
    ("≅", "≇"),
    ("∃", "∄"),
    ("∣", "∤"),
    ("∥", "∦"),
];

/// Commands that stand for one character, or for spacing.
#[allow(clippy::too_many_lines)]
fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "," | "thinspace" => "thin",
        ":" | ">" | "medspace" => "med",
        ";" | "thickspace" => "thick",
        "quad" | "enspace" => "quad",
        "qquad" => "wide",
        " " => "space",
        "{" | "lbrace" => "\\{",
        "}" | "rbrace" => "\\}",
        "%" => "%",
        "#" => "\\#",
        "&" => "\\&",
        "_" => "\\_",
        "|" | "Vert" | "lVert" | "rVert" => "‖",
        "vert" | "lvert" | "rvert" => "\\|",
        "lbrack" => "\\[",
        "rbrack" => "\\]",
        "colon" => "\\:",
        "backslash" | "setminus" | "smallsetminus" => "∖",
        "bmod" | "mod" => "mod",

        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "varkappa" => "ϰ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "omicron" => "ο",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "digamma" => "ϝ",

        "R" | "reals" | "Reals" => "ℝ",
        "N" | "natnums" => "ℕ",
        "Z" => "ℤ",
        "Q" => "ℚ",
        "Complex" | "cnums" => "ℂ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "aleph" => "ℵ",
        "beth" => "ℶ",
        "ell" => "ℓ",
        "hbar" | "hslash" => "ℏ",
        "imath" => "ı",
        "jmath" => "ȷ",
        "wp" => "℘",
        "partial" => "∂",
        "nabla" => "∇",
        "infty" => "∞",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "nexists" => "∄",
        "neg" | "lnot" => "¬",
        "top" => "⊤",
        "bot" | "perp" => "⊥",
        "angle" => "∠",
        "measuredangle" => "∡",
        "triangle" => "△",
        "square" | "Box" => "□",
        "blacksquare" | "qed" => "■",
        "Diamond" | "diamond" => "⋄",
        "lozenge" => "◊",
        "star" => "⋆",
        "bigstar" => "★",
        "ast" => "∗",
        "prime" => "′",
        "degree" => "°",
        "checkmark" => "✓",
        "dagger" => "†",
        "ddagger" => "‡",
        "S" => "§",
        "P" => "¶",
        "pounds" => "£",
        "copyright" => "©",
        "clubsuit" => "♣",
        "diamondsuit" => "♢",
        "heartsuit" => "♡",
        "spadesuit" => "♠",
        "flat" => "♭",
        "natural" => "♮",
        "sharp" => "♯",

        "ldots" | "dots" | "dotsc" | "dotso" | "mathellipsis" => "…",
        "cdots" | "dotsb" | "dotsm" | "dotsi" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",

        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "div" => "÷",
        "cdot" | "cdotp" => "⋅",
        "bullet" => "∙",
        "circ" => "∘",
        "oplus" => "⊕",
        "ominus" => "⊖",
        "otimes" => "⊗",
        "oslash" => "⊘",
        "odot" => "⊙",
        "wedge" | "land" => "∧",
        "vee" | "lor" => "∨",
        "cap" => "∩",
        "cup" => "∪",
        "sqcap" => "⊓",
        "sqcup" => "⊔",
        "uplus" => "⊎",
        "amalg" => "⨿",
        "wr" => "≀",
        "bigcirc" => "◯",
        "ltimes" => "⋉",
        "rtimes" => "⋊",
        "bowtie" => "⋈",

        "sum" => "∑",
        "prod" => "∏",
        "coprod" => "∐",
        "int" | "smallint" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "oiint" => "∯",
        "bigcap" => "⋂",
        "bigcup" => "⋃",
        "bigsqcup" => "⨆",
        "bigvee" => "⋁",
        "bigwedge" => "⋀",
        "bigoplus" => "⨁",
        "bigotimes" => "⨂",
        "bigodot" => "⨀",
        "biguplus" => "⨄",

        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "leqslant" => "⩽",
        "geqslant" => "⩾",
        "leqq" => "≦",
        "geqq" => "≧",
        "lt" => "<",
        "gt" => ">",
        "ne" | "neq" => "≠",
        "ll" => "≪",
        "gg" => "≫",
        "lesssim" => "≲",
        "gtrsim" => "≳",
        "prec" => "≺",
        "succ" => "≻",
        "preceq" | "preccurlyeq" => "≼",
        "succeq" | "succcurlyeq" => "≽",
        "sim" | "thicksim" => "∼",
        "simeq" => "≃",
        "approx" | "thickapprox" => "≈",
        "approxeq" => "≊",
        "cong" => "≅",
        "equiv" => "≡",
        "asymp" => "≍",
        "doteq" => "≐",
        "triangleq" => "≜",
        "coloneqq" | "coloneq" => "≔",
        "eqqcolon" => "≕",
        "propto" | "varpropto" => "∝",
        "mid" => "∣",
        "nmid" => "∤",
        "parallel" => "∥",
        "nparallel" => "∦",
        "models" | "vDash" => "⊨",
        "vdash" => "⊢",
        "dashv" => "⊣",
        "Vdash" => "⊩",
        "in" | "isin" => "∈",
        "notin" => "∉",
        "ni" | "owns" => "∋",
        "subset" => "⊂",
        "supset" => "⊃",
        "subseteq" => "⊆",
        "supseteq" => "⊇",
        "subsetneq" => "⊊",
        "supsetneq" => "⊋",
        "nsubseteq" => "⊈",
        "nsupseteq" => "⊉",
        "sqsubset" => "⊏",
        "sqsupset" => "⊐",
        "sqsubseteq" => "⊑",
        "sqsupseteq" => "⊒",
        "smile" => "⌣",
        "frown" => "⌢",
        "therefore" => "∴",
        "because" => "∵",
        "vartriangleleft" | "lhd" => "⊲",
        "vartriangleright" | "rhd" => "⊳",
        "trianglelefteq" | "unlhd" => "⊴",
        "trianglerighteq" | "unrhd" => "⊵",

        "to" | "rightarrow" | "rarr" => "→",
        "gets" | "leftarrow" | "larr" => "←",
        "leftrightarrow" | "lrarr" => "↔",
        "uparrow" => "↑",
        "downarrow" => "↓",
        "updownarrow" => "↕",
        "Rightarrow" | "rArr" => "⇒",
        "Leftarrow" | "lArr" => "⇐",
        "Leftrightarrow" => "⇔",
        "Uparrow" => "⇑",
        "Downarrow" => "⇓",
        "longrightarrow" => "⟶",
        "longleftarrow" => "⟵",
        "longleftrightarrow" => "⟷",
        "implies" | "Longrightarrow" => "⟹",
        "impliedby" | "Longleftarrow" => "⟸",
        "iff" | "Longleftrightarrow" => "⟺",
        "mapsto" => "↦",
        "longmapsto" => "⟼",
        "hookrightarrow" => "↪",
        "hookleftarrow" => "↩",
        "rightharpoonup" => "⇀",
        "rightharpoondown" => "⇁",
        "leftharpoonup" => "↼",
        "leftharpoondown" => "↽",
        "rightleftharpoons" => "⇌",
        "nearrow" => "↗",
        "searrow" => "↘",
        "swarrow" => "↙",
        "nwarrow" => "↖",
        "rightsquigarrow" | "leadsto" => "⇝",
        "nrightarrow" => "↛",
        "nleftarrow" => "↚",
        "rightrightarrows" => "⇉",
        "circlearrowleft" => "↺",
        "circlearrowright" => "↻",

        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "llbracket" | "lBrack" => "⟦",
        "rrbracket" | "rBrack" => "⟧",
        "ulcorner" => "⌜",
        "urcorner" => "⌝",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::warnings::SilkprintWarning;

    fn typst(latex: &str) -> String {
        convert(latex, &mut Macros::default()).unwrap_or_else(|| "left alone".to_string())
    }

    #[test]
    fn equation_numbers_stay() {
        assert_eq!(typst("x = y \\tag{1}"), "x = y quad \"(1)\"");
        assert_eq!(typst("x \\tag*{A.2}"), "x quad \"A.2\"");
        assert_eq!(typst("x \\label{eq:1} \\notag"), "x");
    }

    #[test]
    fn typst_math_passes_through() {
        for source in [
            "x^2 + y^2 = z^2",
            "sum_(i=1)^n i = (n(n+1))/2",
            "phi = (1 + sqrt(5))/2 approx 1.618",
            "mat(1, 2; 3, 4)",
            "a &= b \\\n &= c",
            "x plus.minus y",
            "f'(x)",
        ] {
            assert_eq!(typst(source), "left alone", "{source}");
        }
    }

    #[test]
    fn common_latex_is_translated() {
        for (latex, expected) in [
            (r"\frac{a}{b}", "frac(a, b)"),
            (r"\frac12", "frac(1, 2)"),
            (r"E = mc^2", "E = m c^(2)"),
            (r"\alpha(x, y)", "α ( x , y )"),
            (r"x_{ij}^{2}", "x_(i j)^(2)"),
            (r"\sqrt[3]{x}", "root(3, x)"),
            (r"\mathbb{R}^n", "bb(R)^(n)"),
            (
                r"\left( \frac{a}{b} \right)^2",
                "lr(\\( frac(a, b) \\))^(2)",
            ),
            (r"\sum_{i=0}^{\infty} x_i", "∑_(i = 0)^(∞) x_(i)"),
            (r"\text{if } x > 0", "\"if \"x > 0"),
            (r"15\,\mu\text{m}", "15 thin μ\"m\""),
            (r"\mathrm{softmax}(z)", "\"softmax\"( z )"),
            (r"\mathrm{d}x", "upright(d) x"),
            (
                r"\operatorname*{argmin}_x f",
                "op(\"argmin\", limits: #true)_(x) f",
            ),
            (r"\beta(a, b) = \{1, 2\}", "β ( a , b ) = \\{ 1 , 2 \\}"),
            (r"\frac{f(a, b)}{c}", "frac(f \\( a \\, b \\), c)"),
            (r"[0, 1)^{2}", "\\[ 0 , 1 \\)^(2)"),
            (r"a \not= b", "a ≠ b"),
            (r"x \in X \\ y \in Y", "x ∈ X \\ y ∈ Y"),
            (r"\underbrace{a+b}_{n}", "underbrace(a + b, n)"),
            (r"{}^{14}C", "\"\"^(14) C"),
        ] {
            assert_eq!(typst(latex), expected, "{latex}");
        }
    }

    #[test]
    fn environments_become_matrices_and_aligned_rows() {
        assert_eq!(
            typst(r"\begin{pmatrix} a & b \\ c & \end{pmatrix}"),
            "mat(delim: \"(\", a, b; c, \"\")"
        );
        assert_eq!(
            typst(r"\begin{aligned} x &= 1 \\[4pt] &= 2 \end{aligned}"),
            "x & = 1 \\\n & = 2"
        );
        assert_eq!(
            typst(r"|x| = \begin{cases} x & x \ge 0 \\ -x & \text{else} \end{cases}"),
            "\\| x \\| = cases(x & x ≥ 0, - x & \"else\")"
        );
        assert_eq!(
            typst(r"\begin{array}{c|c} a & b \\ \hline c & d \end{array}"),
            "mat(delim: #none, a, b; c, d)"
        );
    }

    #[test]
    fn macros_apply_to_later_formulas() {
        let mut macros = Macros::default();
        let mut convert_with =
            |latex: &str| convert(latex, &mut macros).unwrap_or_else(|| panic!("{latex}"));

        assert_eq!(convert_with(r"\newcommand{\E}[1]{\mathbb{E}[#1]}"), "");
        assert_eq!(convert_with(r"\def\vx{\mathbf{x}}"), "");
        assert_eq!(convert_with(r"\DeclareMathOperator{\tr}{tr}"), "");
        assert_eq!(
            convert_with(r"\E{\vx^2}"),
            "bb(E) \\[ upright(bold(x))^(2) \\]"
        );
        assert_eq!(convert_with(r"\tr A"), "op(\"tr\") A");
    }

    #[test]
    fn a_macro_that_calls_itself_is_given_up_on() {
        let mut macros = Macros::default();
        let looping = r"\def\a{\a\a} \a";

        assert_eq!(convert(looping, &mut macros), None);
    }

    #[test]
    fn chains_and_explosions_are_given_up_on() {
        for command in [r"\hat", r"\not", r"\sqrt", r"\mathrm\hat"] {
            let chain = command.repeat(50_000) + " x";
            assert_eq!(convert(&chain, &mut Macros::default()), None, "{command}");
        }
        let mut macros = Macros::default();
        let doubling = (b'b'..=b'z').fold(r"\def\a#1{#1#1#1#1}".to_string(), |all, name| {
            let (name, before) = (char::from(name), char::from(name - 1));
            all + &format!(r"\def\{name}#1{{\{before}{{\{before}{{#1}}}}}}")
        });
        assert!(convert(&doubling, &mut macros).is_some());
        for _ in 0..200 {
            assert_eq!(convert(r"\z{x}", &mut macros), None);
        }
    }

    #[test]
    fn unknown_commands_leave_the_source_alone() {
        for source in [
            r"\foo{x}",
            r"\frac{a}",
            r"\begin{tikzcd} a \end{tikzcd}",
            r"\left( x",
            r"x # y",
            r"x $ y",
        ] {
            assert_eq!(typst(source), "left alone", "{source}");
        }
        let deep = format!("\\alpha{}{}", "{".repeat(5000), "}".repeat(5000));
        assert_eq!(typst(&deep), "left alone");
    }

    #[test]
    fn untranslatable_formulas_are_reported() {
        let body = "a $\\foo{x}$ b $\\alpha$ c $x$\n\n$$\\frac{a}$$\n";
        let (_, warnings) =
            crate::render(body, None, &crate::RenderOptions::default()).expect("should render");
        let reported: Vec<&str> = warnings
            .iter()
            .filter_map(|warning| match warning {
                SilkprintWarning::MathUnsupported { formula, .. } => Some(formula.as_str()),
                _ => None,
            })
            .collect();

        assert_eq!(reported, ["\\foo{x}", "\\frac{a}"]);
    }

    /// Typst looks `read` up in its standard library when code asks for it,
    /// and `std` leads there without any code.
    #[test]
    fn formulas_that_reach_for_files_are_not_vouched_for() {
        for source in ["#read(\"secret.txt\")", "std.read(\"secret.txt\")"] {
            assert!(!is_typst(source), "{source}");
            let translated = typst(source);
            assert!(!translated.contains("read"), "{translated}");
        }
    }

    /// Checked against the compiler, because a name can exist and still not be
    /// callable.
    #[test]
    fn everything_the_translator_writes_compiles() {
        let mut body = String::new();
        for (command, _) in FUNCTIONS {
            let _ = writeln!(body, "$\\{command}{{x}} + \\{command}{{}}$\n");
        }
        for name in OPERATORS {
            let _ = writeln!(body, "$\\{name}_{{x}} (y)$\n");
        }
        for (plain, _) in NEGATED {
            let _ = writeln!(body, "$a \\not{plain} b$\n");
        }
        // Everything `symbol` matches, read from this file.
        let source = include_str!("latex.rs");
        let table = source
            .split("fn symbol(name: &str)")
            .nth(1)
            .and_then(|rest| rest.split("_ => return None").next())
            .expect("symbol table");
        let mut count = 0;
        for line in table.lines() {
            let Some((names, _)) = line.split_once("=> \"") else {
                continue;
            };
            for name in names.split('|').map(|name| name.trim().trim_matches('"')) {
                if name.chars().all(|ch| ch.is_ascii_alphabetic()) && !name.is_empty() {
                    let _ = writeln!(body, "$a \\{name} b_{{\\{name}}} + 1$\n");
                    count += 1;
                }
            }
        }
        assert!(count > 250, "{count}");
        for formula in [
            r"\left\{ x \middle| \frac{1}{2} \right\} \pmod{n}",
            r"\begin{vmatrix} a & b \\ c & d \end{vmatrix} \xrightarrow[b]{a} \overset{!}{=}",
            r"\left. \begin{aligned} a &= b, \\ c &= d; \end{aligned} \right\rbrace",
            r"\boldsymbol{\theta}_{t+1}' = \widehat{\beta}, \substack{a \\ b} \quad \, \;",
            r"\operatorname{Tr}(A) \overbrace{x : y / z}^{\text{a ``quote''}} \binom{n}{k}",
        ] {
            let _ = writeln!(body, "$${formula}$$\n");
        }
        let (_, warnings) =
            crate::render(&body, None, &crate::RenderOptions::default()).expect("should render");

        assert!(warnings.is_empty(), "{warnings:?}");
    }
}
