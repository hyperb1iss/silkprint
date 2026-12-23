//! Writes `MathML` as LaTeX, for pages that kept no other source.

use ego_tree::NodeRef;
use scraper::{ElementRef, Node};

/// Elements nested deeper than this are left out.
const MAX_DEPTH: usize = 48;

/// Operators whose limits go above and below on their own.
const TAKES_LIMITS: &[&str] = &[
    "∑", "∏", "∐", "∫", "∬", "∭", "∮", "⋂", "⋃", "⋁", "⋀", "⨁", "⨂", "⨀", "⨄", "⨆", "lim", "max",
    "min", "sup", "inf", "lim sup", "lim inf", "det", "gcd", "Pr", "arg max", "arg min",
];

pub fn to_latex(math: NodeRef<'_, Node>) -> String {
    children(math, 0)
}

fn children(node: NodeRef<'_, Node>, depth: usize) -> String {
    let parts: Vec<String> = node
        .children()
        .filter_map(ElementRef::wrap)
        .map(|child| element(child, depth + 1))
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(" ")
}

fn element(node: ElementRef<'_>, depth: usize) -> String {
    if depth > MAX_DEPTH {
        return String::new();
    }
    let value = node.value();
    let parts: Vec<ElementRef<'_>> = node.child_elements().collect();
    let part = |idx: usize| {
        parts
            .get(idx)
            .map(|part| element(*part, depth + 1))
            .unwrap_or_default()
    };
    let text = || {
        let text: String = node.text().collect();
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    match value.name() {
        "mi" => identifier(&text(), value.attr("mathvariant")),
        "mn" | "mo" => escape(&text()),
        "mtext" | "ms" => format!("\\text{{{}}}", escape(&text())),
        "mfrac" => format!("\\frac{{{}}}{{{}}}", part(0), part(1)),
        "msqrt" => format!("\\sqrt{{{}}}", children(*node, depth)),
        "mroot" => format!("\\sqrt[{}]{{{}}}", part(1), part(0)),
        "msup" => format!("{{{}}}^{{{}}}", part(0), part(1)),
        "msub" => format!("{{{}}}_{{{}}}", part(0), part(1)),
        "msubsup" | "mmultiscripts" => {
            format!("{{{}}}_{{{}}}^{{{}}}", part(0), part(1), part(2))
        }
        "mover" => over(&parts, &part(0), &part(1)),
        "munder" => under(&parts, &part(0), &part(1)),
        "munderover" => {
            let (base, below, above) = (part(0), part(1), part(2));
            if takes_limits(&parts) {
                format!("{base}_{{{below}}}^{{{above}}}")
            } else {
                format!("\\overset{{{above}}}{{\\underset{{{below}}}{{{base}}}}}")
            }
        }
        "mfenced" => {
            let open = value.attr("open").unwrap_or("(");
            let close = value.attr("close").unwrap_or(")");
            let inner: Vec<String> = (0..parts.len()).map(part).collect();
            format!("{} {} {}", escape(open), inner.join(" , "), escape(close))
        }
        "mtable" => {
            // Pairs of right and left aligned columns line up equations.
            let aligned = value
                .attr("columnalign")
                .is_some_and(|align| align.starts_with("right left"));
            let name = if aligned { "aligned" } else { "matrix" };
            let rows: Vec<String> = parts
                .iter()
                .map(|row| {
                    let cells: Vec<String> = row
                        .child_elements()
                        .map(|cell| children(*cell, depth + 1))
                        .collect();
                    cells.join(" & ")
                })
                .collect();
            format!("\\begin{{{name}}} {} \\end{{{name}}}", rows.join(" \\\\ "))
        }
        "annotation" | "annotation-xml" | "mspace" | "mphantom" | "mprescripts" | "none" => {
            String::new()
        }
        _ => children(*node, depth),
    }
}

/// A name in the typeface it asks for. Several letters together are upright.
pub fn identifier(text: &str, variant: Option<&str>) -> String {
    let single = text.chars().count() == 1;
    let command = match variant {
        Some("bold" | "bold-italic") => "mathbf",
        Some("double-struck") => "mathbb",
        Some("script") => "mathcal",
        Some("fraktur") => "mathfrak",
        _ if !single => "operatorname",
        Some("normal") if text.is_ascii() => "mathrm",
        _ => return escape(text),
    };
    if text.is_empty() {
        return String::new();
    }
    format!("\\{command}{{{}}}", escape(text))
}

fn takes_limits(parts: &[ElementRef<'_>]) -> bool {
    let base: String = parts
        .first()
        .map(|base| base.text().collect::<String>())
        .unwrap_or_default();
    TAKES_LIMITS.contains(&base.trim())
}

fn over(parts: &[ElementRef<'_>], base: &str, above: &str) -> String {
    let mark: String = parts
        .get(1)
        .map(|part| part.text().collect::<String>())
        .unwrap_or_default();
    match accent(mark.trim()) {
        Some(accent) => format!("\\{accent}{{{base}}}"),
        None if takes_limits(parts) => format!("{base}^{{{above}}}"),
        None => format!("\\overset{{{above}}}{{{base}}}"),
    }
}

/// The command for a mark drawn over a letter.
pub fn accent(mark: &str) -> Option<&'static str> {
    Some(match mark {
        "^" | "ˆ" | "\u{302}" => "hat",
        "~" | "˜" | "\u{303}" => "tilde",
        "¯" | "‾" | "―" | "\u{304}" | "\u{305}" | "_" => "overline",
        "→" | "\u{20d7}" => "vec",
        "˙" | "." | "\u{307}" => "dot",
        "¨" | ".." | "\u{308}" => "ddot",
        "ˇ" | "\u{30c}" => "check",
        "˘" | "\u{306}" => "breve",
        "⏞" => "overbrace",
        _ => return None,
    })
}

fn under(parts: &[ElementRef<'_>], base: &str, below: &str) -> String {
    let mark: String = parts
        .get(1)
        .map(|part| part.text().collect::<String>())
        .unwrap_or_default();
    match mark.trim() {
        "_" | "¯" | "‾" => format!("\\underline{{{base}}}"),
        "⏟" => format!("\\underbrace{{{base}}}"),
        _ if takes_limits(parts) => format!("{base}_{{{below}}}"),
        _ => format!("\\underset{{{below}}}{{{base}}}"),
    }
}

/// Text as LaTeX math, minus the invisible operators `MathML` is fond of.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{2061}'..='\u{2064}' | '\u{200b}' | '\u{feff}' => {}
            '{' | '}' | '#' | '%' | '&' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            '\\' => out.push_str("\\backslash "),
            '^' => out.push_str("\\wedge "),
            '~' => out.push_str("\\sim "),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use scraper::Html;

    use super::*;

    fn latex(mathml: &str) -> String {
        let page = Html::parse_document(&format!("<math>{mathml}</math>"));
        let math = super::super::html::elements(page.tree.root())
            .find(|element| element.value().name() == "math")
            .expect("math");
        to_latex(*math)
    }

    #[test]
    fn layout_elements_become_commands() {
        for (mathml, expected) in [
            (
                "<mfrac><mn>1</mn><mrow><mn>2</mn><mi>π</mi></mrow></mfrac>",
                "\\frac{1}{2 π}",
            ),
            (
                "<msubsup><mo>∫</mo><mn>0</mn><mi mathvariant=normal>∞</mi></msubsup>",
                "{∫}_{0}^{∞}",
            ),
            (
                "<mover><mi>f</mi><mo>^</mo></mover><mo>\u{2061}</mo><mo>(</mo><mi>ξ</mi><mo>)</mo>",
                "\\hat{f} ( ξ )",
            ),
            (
                "<munder><mi>lim</mi><mrow><mi>x</mi><mo>→</mo><mn>0</mn></mrow></munder>",
                "\\operatorname{lim}_{x → 0}",
            ),
            (
                "<mroot><mi>x</mi><mn>3</mn></mroot><mtext>if</mtext>",
                "\\sqrt[3]{x} \\text{if}",
            ),
            (
                "<mtable><mtr><mtd><mi>a</mi></mtd><mtd><mi>b</mi></mtd></mtr><mtr><mtd><mi>c</mi></mtd></mtr></mtable>",
                "\\begin{matrix} a & b \\\\ c \\end{matrix}",
            ),
            (
                "<mi mathvariant=double-struck>R</mi><mo>{</mo>",
                "\\mathbb{R} \\{",
            ),
        ] {
            assert_eq!(latex(mathml), expected, "{mathml}");
        }
    }

    #[test]
    fn incomplete_elements_are_survived() {
        for mathml in [
            "<mfrac></mfrac>",
            "<munderover><mi>x</mi></munderover>",
            "<mroot>",
        ] {
            latex(mathml);
        }
        latex(&"<mrow>".repeat(2000));
    }
}
