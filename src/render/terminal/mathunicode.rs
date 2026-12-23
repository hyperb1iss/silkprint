//! Formulas as a line of text, for sentences and terminals without graphics.
//!
//! Typst's own parser reads them and its symbols name them, so whatever the PDF
//! understands is understood here. The space between things is worked out from
//! what they are, the way math is typeset, and not from the source.

use typst::foundations::{Scope, Symbol, Value};
use typst::syntax::ast::{self, AstNode, Expr, MathAccess, MathArgItem};
use typst::syntax::parse_math;
use typst::utils::default_math_class;
use unicode_math_class::MathClass;

use crate::render::math;

#[derive(Clone, Copy)]
enum Script {
    Super,
    Sub,
}

/// Write a formula on one line, or return its source when it can't be done.
pub fn render_inline(source: &str) -> String {
    render(source).map_or_else(|| source.to_string(), |lines| lines.join("  "))
}

/// Write a formula with a line for each of its own.
pub fn render_display(source: &str) -> Vec<String> {
    render(source).unwrap_or_else(|| source.lines().map(str::to_string).collect())
}

fn render(source: &str) -> Option<Vec<String>> {
    math::equation(source, true).ok()?;
    let root = parse_math(source);
    let atoms = Writer {
        scope: math::scope(),
    }
    .math(root.cast()?)?;
    let lines = atoms.split(|atom| atom.kind == Kind::LineBreak);
    Some(lines.map(join).collect())
}

/// What an atom is, which decides the space around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ordinary,
    /// Such as `a/b` and `x_β`, which run into whatever comes next.
    Loose,
    /// Quoted words. The spaces around them are part of the sentence.
    Words,
    /// Such as a sum or a sine.
    Operator,
    Binary,
    Relation,
    Punctuation,
    Opening,
    Closing,
    Space,
    LineBreak,
}

#[derive(Debug, Clone)]
struct Atom {
    text: String,
    kind: Kind,
    /// Whether the source has a space in front of it.
    spaced: bool,
}

impl Atom {
    fn new(text: impl Into<String>, kind: Kind) -> Self {
        Self {
            text: text.into(),
            kind,
            spaced: false,
        }
    }
}

struct Writer<'a> {
    scope: &'a Scope,
}

impl Writer<'_> {
    fn math(&self, math: ast::Math<'_>) -> Option<Vec<Atom>> {
        let mut out: Vec<Atom> = Vec::new();
        let mut spaced = false;
        for expr in math.exprs() {
            if matches!(expr, Expr::Space(_)) {
                spaced = true;
                continue;
            }
            let mut atoms = self.expr(expr)?;
            if let Some(first) = atoms.first_mut() {
                first.spaced |= std::mem::take(&mut spaced);
            }
            out.append(&mut atoms);
        }
        Some(out)
    }

    fn expr(&self, expr: Expr<'_>) -> Option<Vec<Atom>> {
        Some(match expr {
            Expr::Math(math) => self.math(math)?,
            Expr::MathText(text) => match text.get() {
                ast::MathTextKind::Number(text) => vec![Atom::new(text.as_str(), Kind::Ordinary)],
                ast::MathTextKind::Grapheme(text) => vec![symbol(text)],
            },
            Expr::MathIdent(ident) => self.value(MathAccess::MathIdent(ident))?,
            Expr::MathFieldAccess(access) => self.value(MathAccess::MathFieldAccess(access))?,
            Expr::MathShorthand(shorthand) => vec![symbol(&shorthand.get().to_string())],
            Expr::Escape(escape) => vec![symbol(&escape.get().to_string())],
            Expr::Str(words) => vec![Atom::new(words.get().as_str(), Kind::Words)],
            Expr::Linebreak(_) => vec![Atom::new("", Kind::LineBreak)],
            Expr::MathDelimited(delimited) => {
                let mut atoms = self.expr(delimited.open())?;
                atoms.iter_mut().for_each(|atom| atom.kind = Kind::Opening);
                atoms.append(&mut self.math(delimited.body())?);
                let mut close = self.expr(delimited.close())?;
                close.iter_mut().for_each(|atom| atom.kind = Kind::Closing);
                atoms.append(&mut close);
                atoms
            }
            Expr::MathAttach(attach) => {
                let mut atoms = self.expr(attach.base())?;
                let mut scripts = String::new();
                if let Some(primes) = attach.primes() {
                    scripts.push_str(&prime_marks(primes.count()));
                }
                if let Some(bottom) = attach.bottom() {
                    scripts.push_str(&attachment(&self.expr(bottom)?, Script::Sub));
                }
                if let Some(top) = attach.top() {
                    scripts.push_str(&attachment(&self.expr(top)?, Script::Super));
                }
                match atoms.last_mut() {
                    Some(last) => {
                        last.text.push_str(&scripts);
                        if last.kind == Kind::Ordinary && scripts.contains(['^', '_']) {
                            last.kind = Kind::Loose;
                        }
                    }
                    None => atoms.push(Atom::new(scripts, Kind::Ordinary)),
                }
                atoms
            }
            Expr::MathPrimes(primes) => {
                vec![Atom::new(prime_marks(primes.count()), Kind::Ordinary)]
            }
            Expr::MathFrac(frac) => {
                vec![fraction(&self.expr(frac.num())?, &self.expr(frac.denom())?)]
            }
            Expr::MathRoot(root) => {
                vec![radical(root.index(), &self.expr(root.radicand())?)]
            }
            Expr::MathCall(call) => self.call(call)?,
            // Alignment, and constants after a `#`.
            _ => Vec::new(),
        })
    }

    fn value(&self, name: MathAccess<'_>) -> Option<Vec<Atom>> {
        Some(match name {
            MathAccess::MathIdent(name) => match name.as_str() {
                "dif" => vec![Atom::new("d", Kind::Ordinary)],
                "Dif" => vec![Atom::new("D", Kind::Ordinary)],
                "thin" | "med" | "thick" => vec![Atom::new(" ", Kind::Space)],
                "quad" | "wide" => vec![Atom::new("  ", Kind::Space)],
                "liminf" => vec![Atom::new("lim inf", Kind::Operator)],
                "limsup" => vec![Atom::new("lim sup", Kind::Operator)],
                name => match self.scope.get(name)?.read() {
                    Value::Symbol(found) => vec![symbol(found.get())],
                    // The operators are the only other things with a name.
                    Value::Content(_) => vec![Atom::new(name, Kind::Operator)],
                    _ => return None,
                },
            },
            MathAccess::MathFieldAccess(_) => vec![symbol(self.symbol(name)?.get())],
        })
    }

    fn symbol(&self, name: MathAccess<'_>) -> Option<Symbol> {
        match name {
            MathAccess::MathIdent(name) => match self.scope.get(name.as_str())?.read() {
                Value::Symbol(found) => Some(found.clone()),
                _ => None,
            },
            MathAccess::MathFieldAccess(access) => {
                let target = self.symbol(access.target())?;
                target.modified((), access.field().as_str()).ok()
            }
        }
    }

    fn call(&self, call: ast::MathCall<'_>) -> Option<Vec<Atom>> {
        let name = call.callee().to_untyped().full_text();
        let is_func = match call.callee() {
            MathAccess::MathIdent(name) => {
                matches!(self.scope.get(name.as_str())?.read(), Value::Func(_))
            }
            MathAccess::MathFieldAccess(_) => false,
        };
        if !is_func && let Some(symbol) = self.symbol(call.callee()) {
            if let Some(mark) = accent(symbol.get()) {
                return self.accented(&self.first(call)?, mark);
            }
            if symbol.func().is_ok() {
                let (open, close) = match name.split('.').next()? {
                    "ceil" => ("⌈", "⌉"),
                    "floor" => ("⌊", "⌋"),
                    _ => return None,
                };
                return Some(enclosed(open, self.first(call)?, close));
            }
        }
        if !is_func {
            // Just a name with something in parentheses after it.
            let mut atoms = self.value(call.callee())?;
            atoms.append(&mut self.arguments(call.args())?);
            return Some(atoms);
        }

        let mut args = self.positional(call.args())?;
        let mut rows = std::iter::from_fn(|| (!args.is_empty()).then(|| args.remove(0)));
        Some(match name.as_str() {
            "frac" => vec![fraction(&rows.next()?.0, &rows.next()?.0)],
            "sqrt" => vec![radical(None, &rows.next()?.0)],
            "root" => {
                let index = rows.next()?.0;
                let Some((radicand, _)) = rows.next() else {
                    return Some(vec![radical(None, &index)]);
                };
                match join(&index).parse() {
                    Ok(index @ 3..=4) => vec![radical(Some(index), &radicand)],
                    _ => {
                        let mut root = radical(None, &radicand);
                        root.text.insert_str(0, &attachment(&index, Script::Super));
                        vec![root]
                    }
                }
            }
            "abs" => enclosed("|", rows.next()?.0, "|"),
            "norm" => enclosed("‖", rows.next()?.0, "‖"),
            "round" => enclosed("⌊", rows.next()?.0, "⌉"),
            "binom" => {
                let all: Vec<String> = rows.map(|(atoms, _)| join(&atoms)).collect();
                vec![Atom::new(format!("C({})", all.join(", ")), Kind::Ordinary)]
            }
            "vec" => {
                let all: Vec<String> = rows.map(|(atoms, _)| join(&atoms)).collect();
                vec![Atom::new(format!("[{}]", all.join(", ")), Kind::Ordinary)]
            }
            "cases" => {
                let all: Vec<String> = rows.map(|(atoms, _)| join(&atoms)).collect();
                vec![Atom::new(format!("{{{}}}", all.join("; ")), Kind::Ordinary)]
            }
            "mat" => {
                let mut text = String::from("[");
                let mut rows = rows.peekable();
                while let Some((atoms, ends_row)) = rows.next() {
                    text.push_str(&join(&atoms));
                    if rows.peek().is_some() {
                        text.push_str(if ends_row { "; " } else { "  " });
                    }
                }
                text.push(']');
                vec![Atom::new(text, Kind::Ordinary)]
            }
            "accent" => {
                let base = rows.next()?.0;
                let mark = accent(&join(&rows.next()?.0))?;
                self.accented(&base, mark)?
            }
            "overline" => self.accented(&rows.next()?.0, '\u{305}')?,
            "underline" => self.accented(&rows.next()?.0, '\u{332}')?,
            "bb" => letters(rows.next()?.0, double_struck),
            "cal" | "scr" => letters(rows.next()?.0, script_letter),
            "op" => {
                let text = join(&rows.next()?.0);
                vec![Atom::new(text, Kind::Operator)]
            }
            "class" => rows.nth(1)?.0,
            // How it looks changes, or what's written around it, but not what
            // it says.
            "lr" | "mid" | "upright" | "italic" | "bold" | "serif" | "sans" | "frak" | "mono"
            | "display" | "inline" | "script" | "sscript" | "scripts" | "limits" | "stretch"
            | "cancel" | "underbrace" | "overbrace" | "underbracket" | "overbracket"
            | "underparen" | "overparen" | "undershell" | "overshell" => rows.next()?.0,
            _ => return None,
        })
    }

    /// Arguments and whether a semicolon follows, without the named ones.
    fn positional(&self, args: ast::MathArgs<'_>) -> Option<Vec<(Vec<Atom>, bool)>> {
        args.arg_items()
            .filter_map(|item| match item.arg {
                ast::Arg::Pos(expr) => {
                    Some(self.expr(expr).map(|atoms| (atoms, item.ends_in_semicolon)))
                }
                ast::Arg::Named(_) => None,
                ast::Arg::Spread(_) => Some(None),
            })
            .collect()
    }

    fn first(&self, call: ast::MathCall<'_>) -> Option<Vec<Atom>> {
        let mut args = self.positional(call.args())?;
        (!args.is_empty()).then(|| args.remove(0).0)
    }

    fn arguments(&self, args: ast::MathArgs<'_>) -> Option<Vec<Atom>> {
        let mut out = Vec::new();
        let mut spaced = false;
        for item in args.content_items() {
            let mut atoms = match item {
                MathArgItem::Space(_) => {
                    spaced = true;
                    continue;
                }
                MathArgItem::Arg(ast::Arg::Pos(expr)) => self.expr(expr)?,
                MathArgItem::Arg(_) => return None,
                MathArgItem::LeftParen(..) => vec![Atom::new("(", Kind::Opening)],
                MathArgItem::RightParen(..) => vec![Atom::new(")", Kind::Closing)],
                MathArgItem::Comma(..) => vec![Atom::new(",", Kind::Punctuation)],
                MathArgItem::Semicolon(..) => vec![Atom::new(";", Kind::Punctuation)],
            };
            if let Some(first) = atoms.first_mut() {
                first.spaced |= std::mem::take(&mut spaced);
            }
            out.append(&mut atoms);
        }
        Some(out)
    }

    /// Marks that go over or under a letter. Lines go along all of them.
    #[allow(clippy::unused_self)]
    fn accented(&self, base: &[Atom], mark: char) -> Option<Vec<Atom>> {
        let text = join(base);
        let is_line = matches!(mark, '\u{305}' | '\u{332}');
        let mut out = String::new();
        for (idx, ch) in text.chars().enumerate() {
            out.push(ch);
            if idx == 0 || is_line && ch != ' ' {
                out.push(mark);
            }
        }
        (!text.is_empty()).then(|| vec![Atom::new(out, Kind::Ordinary)])
    }
}

/// A character with the kind Unicode gives it.
fn symbol(text: &str) -> Atom {
    let mut chars = text.chars().filter(|ch| *ch != '\u{fe0e}');
    let class = match (chars.next(), chars.next()) {
        (Some(ch), None) => default_math_class(ch),
        _ => None,
    };
    let kind = match class {
        Some(MathClass::Binary | MathClass::Vary) => Kind::Binary,
        Some(MathClass::Relation) => Kind::Relation,
        Some(MathClass::Punctuation) => Kind::Punctuation,
        Some(MathClass::Opening) => Kind::Opening,
        Some(MathClass::Closing) => Kind::Closing,
        Some(MathClass::Large) => Kind::Operator,
        Some(MathClass::Space) => return Atom::new(" ", Kind::Space),
        _ => Kind::Ordinary,
    };
    Atom::new(text, kind)
}

/// Put atoms next to each other with the space they need.
fn join(atoms: &[Atom]) -> String {
    use Kind::{
        Binary, Closing, LineBreak, Loose, Opening, Operator, Ordinary, Punctuation, Relation,
        Space, Words,
    };
    let mut out = String::new();
    let mut previous: Option<&Atom> = None;
    let mut before = Opening;
    for (idx, atom) in atoms.iter().enumerate() {
        let mut kind = atom.kind;
        // A sign without something on both sides belongs to what it stands
        // next to.
        let follows = atoms[idx + 1..].iter().find(|next| next.kind != Space);
        let has_left = !matches!(
            before,
            Opening | Binary | Relation | Punctuation | Operator | LineBreak
        );
        let has_right = follows
            .is_some_and(|next| !matches!(next.kind, Closing | Relation | Punctuation | LineBreak));
        if kind == Binary && !(has_left && has_right) {
            kind = Ordinary;
        }
        let is_apart = match (before, kind) {
            (_, Space | LineBreak | Closing | Punctuation)
            | (Space | Opening | LineBreak, _)
            | (Operator, Opening) => false,
            (Words, _) | (_, Words) => atom.spaced,
            // A thousands separator and not a list.
            (Punctuation, Ordinary) => {
                atom.spaced || !atom.text.starts_with(|ch: char| ch.is_ascii_digit())
            }
            (Binary | Relation | Punctuation | Operator, _)
            | (_, Binary | Relation | Operator)
            | (Loose, Ordinary | Opening | Loose)
            | (Ordinary | Closing, Loose) => true,
            _ => false,
        };
        if is_apart && previous.is_some() {
            out.push(' ');
        }
        out.push_str(&atom.text);
        previous = Some(atom);
        if kind != Space || before != Opening {
            before = kind;
        }
    }
    out.trim().to_string()
}

fn enclosed(open: &str, mut inner: Vec<Atom>, close: &str) -> Vec<Atom> {
    inner.insert(0, Atom::new(open, Kind::Opening));
    inner.push(Atom::new(close, Kind::Closing));
    inner
}

/// Whether atoms can stand next to a slash or a root sign without parentheses.
fn is_simple(atoms: &[Atom]) -> bool {
    match atoms {
        [] | [_] => true,
        // `dx`, and `f(x)`.
        [first, _] if matches!(first.text.as_str(), "d" | "∂" | "Δ") => true,
        [first, open, inner @ .., close] => {
            first.kind == Kind::Ordinary
                && open.kind == Kind::Opening
                && close.kind == Kind::Closing
                && inner.iter().all(|atom| atom.kind != Kind::Closing)
        }
        _ => false,
    }
}

fn grouped(atoms: &[Atom]) -> String {
    let text = join(atoms);
    let is_grouped = matches!(atoms, [first, inner @ .., last]
        if first.kind == Kind::Opening
            && last.kind == Kind::Closing
            && inner.iter().all(|atom| atom.kind != Kind::Closing));
    if is_simple(atoms) || is_grouped {
        text
    } else {
        format!("({text})")
    }
}

fn fraction(above: &[Atom], below: &[Atom]) -> Atom {
    // Nothing can be misread in `2a/b`, but `1/2a` could go either way.
    let is_product = above
        .iter()
        .all(|atom| matches!(atom.kind, Kind::Ordinary | Kind::Opening | Kind::Closing))
        && !join(above).contains(' ');
    let above = if is_product {
        join(above)
    } else {
        grouped(above)
    };
    Atom::new(format!("{above}/{}", grouped(below)), Kind::Loose)
}

fn radical(index: Option<u8>, radicand: &[Atom]) -> Atom {
    let sign = match index {
        Some(3) => '∛',
        Some(4) => '∜',
        _ => '√',
    };
    Atom::new(format!("{sign}{}", grouped(radicand)), Kind::Ordinary)
}

fn prime_marks(count: usize) -> String {
    match count {
        2 => "″".to_string(),
        3 => "‴".to_string(),
        count => "′".repeat(count),
    }
}

/// A superscript or subscript in small characters, if there are any for it.
fn attachment(atoms: &[Atom], script: Script) -> String {
    let text = join(atoms);
    if let Some(small) = script_text(&text, script) {
        return small;
    }
    let mark = match script {
        Script::Super => '^',
        Script::Sub => '_',
    };
    let tight: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    if tight.chars().count() == 1 {
        return format!("{mark}{tight}");
    }
    format!("{mark}({tight})")
}

/// The combining character for an accent.
fn accent(symbol: &str) -> Option<char> {
    Some(match symbol.chars().next()? {
        '^' | 'ˆ' | '\u{302}' => '\u{302}',
        '~' | '˜' | '∼' | '\u{303}' => '\u{303}',
        '¯' | '‾' | '\u{304}' => '\u{304}',
        '⋅' | '˙' | '.' | '\u{307}' => '\u{307}',
        '¨' | '\u{308}' => '\u{308}',
        '´' | '\u{301}' => '\u{301}',
        '`' | '\u{300}' => '\u{300}',
        '˘' | '\u{306}' => '\u{306}',
        'ˇ' | '\u{30c}' => '\u{30c}',
        '∘' | '○' | '\u{30a}' => '\u{30a}',
        '→' | '\u{20d7}' => '\u{20d7}',
        '←' | '\u{20d6}' => '\u{20d6}',
        _ => return None,
    })
}

fn letters(mut atoms: Vec<Atom>, style: fn(char) -> char) -> Vec<Atom> {
    for atom in &mut atoms {
        atom.text = atom.text.chars().map(style).collect();
    }
    atoms
}

/// Only the letters that ordinary fonts have.
fn double_struck(ch: char) -> char {
    match ch {
        'C' => 'ℂ',
        'H' => 'ℍ',
        'N' => 'ℕ',
        'P' => 'ℙ',
        'Q' => 'ℚ',
        'R' => 'ℝ',
        'Z' => 'ℤ',
        ch => ch,
    }
}

fn script_letter(ch: char) -> char {
    match ch {
        'B' => 'ℬ',
        'E' => 'ℰ',
        'F' => 'ℱ',
        'H' => 'ℋ',
        'I' => 'ℐ',
        'L' => 'ℒ',
        'M' => 'ℳ',
        'R' => 'ℛ',
        ch => ch,
    }
}

fn script_text(text: &str, script: Script) -> Option<String> {
    text.chars()
        .filter(|ch| !ch.is_whitespace())
        .map(|ch| script_char(ch, script))
        .collect()
}

/// Prose superscript (`up`) or subscript, or `None` when Unicode has no glyph
/// for some character.
pub fn prose_script(text: &str, up: bool) -> Option<String> {
    script_text(text, if up { Script::Super } else { Script::Sub })
}

fn script_char(ch: char, script: Script) -> Option<char> {
    match script {
        Script::Super => super_char(ch),
        Script::Sub => sub_char(ch),
    }
}

fn super_char(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '\u{2070}',
        '1' => '\u{00b9}',
        '2' => '\u{00b2}',
        '3' => '\u{00b3}',
        '4' => '\u{2074}',
        '5' => '\u{2075}',
        '6' => '\u{2076}',
        '7' => '\u{2077}',
        '8' => '\u{2078}',
        '9' => '\u{2079}',
        '+' => '\u{207a}',
        '-' | '−' => '\u{207b}',
        '=' => '\u{207c}',
        '(' => '\u{207d}',
        ')' => '\u{207e}',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'i' => 'ⁱ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'n' => 'ⁿ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'z' => 'ᶻ',
        'T' => 'ᵀ',
        _ => return None,
    })
}

fn sub_char(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '\u{2080}',
        '1' => '\u{2081}',
        '2' => '\u{2082}',
        '3' => '\u{2083}',
        '4' => '\u{2084}',
        '5' => '\u{2085}',
        '6' => '\u{2086}',
        '7' => '\u{2087}',
        '8' => '\u{2088}',
        '9' => '\u{2089}',
        '+' => '\u{208a}',
        '-' | '−' => '\u{208b}',
        '=' => '\u{208c}',
        '(' => '\u{208d}',
        ')' => '\u{208e}',
        'a' => '\u{2090}',
        'e' => '\u{2091}',
        'h' => '\u{2095}',
        'i' => '\u{1d62}',
        'j' => '\u{2c7c}',
        'k' => '\u{2096}',
        'l' => '\u{2097}',
        'm' => '\u{2098}',
        'n' => '\u{2099}',
        'o' => '\u{2092}',
        'p' => '\u{209a}',
        'r' => '\u{1d63}',
        's' => '\u{209b}',
        't' => '\u{209c}',
        'u' => '\u{1d64}',
        'v' => '\u{1d65}',
        'x' => '\u{2093}',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn space_follows_from_what_things_are() {
        for (source, expected) in [
            (
                "x ( t ) = A e^(- gamma t) cos ( omega t )",
                "x(t) = A e^(−γt) cos(ωt)",
            ),
            ("speed", "speed"),
            ("a+b", "a + b"),
            ("a = -b", "a = −b"),
            ("(-1)^n", "(−1)ⁿ"),
            ("a , b", "a, b"),
            ("1,000 + 2, 3", "1,000 + 2, 3"),
            ("2 x y", "2xy"),
            ("f: X -> Y", "f : X → Y"),
            ("x in RR", "x ∈ ℝ"),
            ("sin x + sin(x)", "sin x + sin(x)"),
            ("n!", "n!"),
            ("x > 0 \"if\" y", "x > 0 if y"),
            ("\"speed\"_max", "speedₘₐₓ"),
            ("a \\ b", "a  b"),
            ("a quad b", "a  b"),
        ] {
            assert_eq!(render_inline(source), expected, "{source}");
        }
    }

    #[test]
    fn scripts_use_small_characters_where_there_are_some() {
        for (source, expected) in [
            ("alpha^2 + beta_1", "α² + β₁"),
            ("sum_(i=1)^n i", "∑ᵢ₌₁ⁿ i"),
            ("integral_0^infinity e^x dif x", "∫₀^∞ eˣdx"),
            ("lim_(x -> 0) f(x)", "lim_(x→0) f(x)"),
            ("x'' + x'_1", "x″ + x′₁"),
            ("A^T", "Aᵀ"),
            ("x^(a b^2)", "x^(ab²)"),
            ("x_beta y", "x_β y"),
        ] {
            assert_eq!(render_inline(source), expected, "{source}");
        }
    }

    #[test]
    fn structures_fit_on_a_line() {
        for (source, expected) in [
            ("1/2 m v^2", "1/2 mv²"),
            ("frac(a + b, 2 c)", "(a + b)/(2c)"),
            ("(d y)/(d x)", "dy/dx"),
            (
                "(-b plus.minus sqrt(b^2 - 4 a c))/(2 a)",
                "(−b ± √(b² − 4ac))/(2a)",
            ),
            ("sqrt(2) + root(3, x) + root(n, x)", "√2 + ∛x + ⁿ√x"),
            ("abs(x) + norm(v) + floor(x)", "|x| + ‖v‖ + ⌊x⌋"),
            ("mat(1, 2; 3, 4)", "[1  2; 3  4]"),
            ("mat(delim: #none, a; b)", "[a; b]"),
            ("vec(x, y)", "[x, y]"),
            ("binom(n, k)", "C(n, k)"),
            (
                "f(x) = cases(1 \"if\" x > 0, 0 \"else\")",
                "f(x) = {1 if x > 0; 0 else}",
            ),
            (
                "hat(x) + arrow(v) + overline(A B)",
                "x\u{302} + v\u{20d7} + A\u{305}B\u{305}",
            ),
            ("cal(L) + bb(R) + bold(x)", "ℒ + ℝ + x"),
            ("phi(x, y)", "φ(x, y)"),
            ("underbrace(a + b, \"sum\")", "a + b"),
            ("op(\"argmax\")_x f", "argmaxₓ f"),
        ] {
            assert_eq!(render_inline(source), expected, "{source}");
        }
    }

    #[test]
    fn what_typst_does_not_know_stays_as_it_was_written() {
        for source in ["x^abc", "foo(x)", "\\foo", "a $ b", "#read(\"x\")"] {
            assert_eq!(render_inline(source), source);
        }
    }

    #[test]
    fn lines_of_a_formula_stay_apart() {
        assert_eq!(render_display("a &= b \\ c &= d"), ["a = b", "c = d"]);
    }
}
