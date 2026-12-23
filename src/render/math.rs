//! Keeps formulas from running Typst code.
//!
//! A formula reaches Typst as Typst math, where `#` starts arbitrary code and
//! `std` names the whole standard library. A document must not be able to do
//! either, and a stray `$` must not end the formula early and turn the rest of
//! it into markup.

use std::sync::LazyLock;

use typst::foundations::Scope;
use typst::syntax::{SyntaxKind, SyntaxNode, parse};
use typst::{Library, LibraryExt};

/// Everything that has a name in a formula.
pub(crate) fn scope() -> &'static Scope {
    static LIBRARY: LazyLock<Library> = LazyLock::new(Library::default);
    LIBRARY.math.scope()
}

/// Wrap a formula in Typst's math delimiters, or say why it can't be one.
///
/// This only vouches for the syntax. A formula can still name something Typst
/// doesn't know, which shows once it is compiled.
pub(crate) fn equation(formula: &str, display: bool) -> Result<String, String> {
    /// Each of these can hold everything before it, and a tree tens of
    /// thousands of them deep overflows the stack just by going away.
    const LINKS: [char; 4] = ['/', '^', '_', '!'];
    const MAX_LINKS: usize = 2000;
    let formula = formula.trim();
    if formula.matches(LINKS).count() > MAX_LINKS {
        return Err("it is too long".to_string());
    }
    let markup = if display {
        format!("$ {formula} $")
    } else {
        format!("${formula}$")
    };

    let root = parse(&markup);
    if let Some(error) = root.errors_and_warnings().0.first() {
        return Err(error.message.to_string());
    }
    let mut parts = root.children();
    let (Some(equation), None) = (parts.next(), parts.next()) else {
        return Err("it doesn't end where it should".to_string());
    };
    if equation.kind() != SyntaxKind::Equation {
        return Err("it isn't a formula".to_string());
    }
    if is_too_deep(equation) {
        return Err("it is nested too deeply".to_string());
    }
    if runs_code(equation) {
        return Err("formulas can't run Typst code".to_string());
    }
    if has_latex(equation) {
        return Err("it uses LaTeX that can't be translated".to_string());
    }
    Ok(markup)
}

/// Typst bounds how deep brackets go, but not chains such as `a/a/a`, where
/// every fraction is inside of the next one, and laying them out overflows the
/// stack.
fn is_too_deep(node: &SyntaxNode) -> bool {
    const MAX_DEPTH: usize = 100;
    let mut left = vec![(node, 0)];
    while let Some((node, depth)) = left.pop() {
        if depth > MAX_DEPTH {
            return true;
        }
        left.extend(node.children().map(|child| (child, depth + 1)));
    }
    false
}

fn runs_code(node: &SyntaxNode) -> bool {
    if node.kind() == SyntaxKind::MathIdent && node.leaf_text() == "std" {
        return true;
    }
    let mut children = node.children().peekable();
    while let Some(child) = children.next() {
        // A constant does nothing, and some arguments can't be written any
        // other way: `mat(delim: #none, ..)`.
        let runs = if child.kind() == SyntaxKind::Hash {
            !children
                .peek()
                .is_some_and(|value| matches!(value.kind(), SyntaxKind::None | SyntaxKind::Bool))
        } else {
            runs_code(child)
        };
        if runs {
            return true;
        }
    }
    false
}

/// Whether a command such as `\foo` is left. Typst reads it as an escaped `f`
/// and two more letters, which is never what was meant.
fn has_latex(node: &SyntaxNode) -> bool {
    if node.kind() == SyntaxKind::Escape {
        let text = node.leaf_text();
        return text[1..].starts_with(|ch: char| ch.is_ascii_alphabetic())
            && !text.starts_with("\\u{");
    }
    node.children().any(has_latex)
}

#[cfg(test)]
mod tests {
    use typst::foundations::{Binding, Func, Value};

    use super::*;

    #[test]
    fn ordinary_math_passes_through() {
        for formula in [
            "E = m c^2",
            "sum_(i=1)^n i = (n(n+1))/2",
            "mat(1, 2; 3, 4)",
            "vec(a, b, delim: \"[\")",
            "x arrow.r y",
            "\"cost in \\# or \\$\"",
            "a \\# b",
            "f(x) = cases(1 \"if\" x > 0, 0 \"else\")",
            "a &= b \\ c &= d",
            "mat(delim: #none, a; b)",
            "op(\"max\", limits: #true)_x",
            "\"two\\nlines\"",
            "\\u{221e}",
            "",
        ] {
            assert_eq!(equation(formula, true), Ok(format!("$ {formula} $")));
        }
        assert_eq!(equation(" x^2 ", false), Ok("$x^2$".to_string()));
    }

    #[test]
    fn code_is_refused() {
        for formula in [
            "#read(\"secret.txt\")",
            "x + #{ 1 + 1 }",
            "mat(1, #read(\"secret.txt\"))",
            "std.read(\"secret.txt\")",
            "sqrt(std.read(\"secret.txt\"))",
            "x^std.read(\"secret.txt\")",
            "#while true {}",
            "#none.at(read(\"secret.txt\"))",
            "#(none)",
            "std_x",
        ] {
            assert!(equation(formula, true).is_err(), "{formula}");
            assert!(equation(formula, false).is_err(), "{formula}");
        }
    }

    #[test]
    fn endless_chains_are_refused() {
        let chain = |link: &str, length: usize| vec!["a"; length].join(link);
        assert!(equation(&chain("/", 20), true).is_ok());
        assert!(
            equation(&chain(" + a/a + ", 1000), true).is_ok(),
            "side by side"
        );
        for length in [200, 2000, 200_000] {
            assert!(equation(&chain("/", length), true).is_err(), "{length}");
        }
        for link in ["^", "_", "!"] {
            assert!(equation(&chain(link, 200_000), true).is_err(), "{link}");
        }
    }

    /// Constants are let through, so no string of tokens may turn one into a
    /// way to call something.
    #[test]
    fn whatever_is_accepted_holds_no_code() {
        const TOKENS: &[&str] = &[
            "#", "#none", "#true", "#false", "none", "std", "evil", ".", "evil()", "(\"f\")", "(",
            ")", "[", "]", "{", "}", ";", ",", ":", " ", "\n", "=", "+", "..", "=>", "x", "1", "^",
            "_", "&", "/", "\"", "\\", "$", "`", "let ", "mat(", "delim: ", "not ", "in ", "if ",
        ];
        fn code(node: &SyntaxNode) -> Option<String> {
            let text = node.leaf_text();
            match node.kind() {
                SyntaxKind::Ident | SyntaxKind::MathIdent if text == "std" => {
                    Some(text.to_string())
                }
                SyntaxKind::Ident if text == "evil" => Some(text.to_string()),
                // The name of an argument is only a name.
                SyntaxKind::Named => node.children().skip(1).find_map(code),
                kind @ (SyntaxKind::FuncCall
                | SyntaxKind::FieldAccess
                | SyntaxKind::Closure
                | SyntaxKind::CodeBlock
                | SyntaxKind::ContentBlock
                | SyntaxKind::Parenthesized
                | SyntaxKind::LetBinding
                | SyntaxKind::Raw) => Some(kind.name().to_string()),
                _ => node.children().find_map(code),
            }
        }

        let mut state = 0x5eed_u64;
        let mut roll = |sides: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(state >> 40).expect("fits") % sides
        };
        let mut constants = 0;
        for _ in 0..200_000 {
            let formula: String = (0..=roll(6)).map(|_| TOKENS[roll(TOKENS.len())]).collect();
            if let Ok(markup) = equation(&formula, roll(2) == 0) {
                assert_eq!(code(&parse(&markup)), None, "{markup}");
                constants += usize::from(formula.contains("#none"));
            }
        }
        assert!(
            constants > 1000,
            "only {constants} formulas used a constant"
        );
    }

    #[test]
    fn leftover_latex_is_refused() {
        for formula in ["\\foo x", "\\a", "sqrt(\\upsilon)"] {
            assert!(equation(formula, false).is_err(), "{formula}");
        }
    }

    #[test]
    fn a_formula_cannot_end_early() {
        for formula in [
            "x $ #read(\"secret.txt\") $ y",
            "x $ plain $ y",
            "x $ y",
            "a // b",
            "a /* b",
        ] {
            assert!(equation(formula, true).is_err(), "{formula}");
        }
        assert!(equation("x \\", false).is_err());
    }

    /// `std` is refused by name, so nothing else in math may lead to a
    /// function that loads files or runs code.
    #[test]
    fn math_reaches_the_standard_library_only_through_std() {
        fn collect(scope: &Scope, found: &mut Vec<Func>) {
            for (_, binding) in scope.iter() {
                match binding.read() {
                    Value::Module(module) => collect(module.scope(), found),
                    Value::Func(func) => {
                        found.push(func.clone());
                        if let Some(scope) = func.scope() {
                            collect(scope, found);
                        }
                    }
                    _ => {}
                }
            }
        }

        let library = Library::default();
        let mut reachable = Vec::new();
        collect(library.math.scope(), &mut reachable);
        assert!(reachable.len() > 20, "the walk should find math functions");

        for name in [
            "read",
            "eval",
            "plugin",
            "image",
            "bibliography",
            "csv",
            "json",
            "toml",
            "yaml",
            "xml",
            "cbor",
        ] {
            let func = match library.global.scope().get(name).map(Binding::read) {
                Some(Value::Func(func)) => func.clone(),
                Some(Value::Type(ty)) => ty.constructor().expect("constructor"),
                other => panic!("`{name}` moved: {other:?}"),
            };
            assert!(!reachable.contains(&func), "{name}");
        }
    }
}
