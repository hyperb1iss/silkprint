//! Keeps formulas from running Typst code.
//!
//! A formula reaches Typst as Typst math, where `#` starts arbitrary code and
//! `std` names the whole standard library. A document must not be able to do
//! either, and a stray `$` must not end the formula early and turn the rest of
//! it into markup.

use typst::syntax::{SyntaxKind, SyntaxNode, parse};

/// Wrap a formula in Typst's math delimiters, or say why it can't be one.
///
/// This only vouches for the syntax. A formula can still name something Typst
/// doesn't know, which shows once it is compiled.
pub(crate) fn equation(formula: &str, display: bool) -> Result<String, String> {
    let formula = formula.trim();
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
    if runs_code(equation) {
        return Err("formulas can't run Typst code".to_string());
    }
    Ok(markup)
}

fn runs_code(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::Hash => true,
        SyntaxKind::MathIdent => node.leaf_text() == "std",
        _ => node.children().any(runs_code),
    }
}

#[cfg(test)]
mod tests {
    use typst::foundations::{Binding, Func, Scope, Value};
    use typst::{Library, LibraryExt};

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
            "std_x",
        ] {
            assert!(equation(formula, true).is_err(), "{formula}");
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
