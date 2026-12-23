//! Writes the formulas in Word documents as LaTeX.

use std::fmt::Write as _;

use roxmltree::Node;

use super::docx::{child, val};
use super::mathml::{accent, escape, identifier};

/// Elements nested deeper than this are left out.
const MAX_DEPTH: usize = 48;

/// LaTeX for an `m:oMath` element.
pub fn to_latex(math: Node<'_, '_>) -> String {
    sequence(math, 0)
}

fn sequence(node: Node<'_, '_>, depth: usize) -> String {
    let parts: Vec<String> = node
        .children()
        .filter(Node::is_element)
        .map(|child| element(child, depth + 1))
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(" ")
}

fn element(node: Node<'_, '_>, depth: usize) -> String {
    if depth > MAX_DEPTH {
        return String::new();
    }
    let part =
        |name: &str| child(node, name).map_or_else(String::new, |part| sequence(part, depth));
    let parts = |name: &'static str| {
        node.children()
            .filter(move |child| child.tag_name().name() == name)
            .map(|part| sequence(part, depth))
            .collect::<Vec<_>>()
    };
    // Settings live in `fPr` next to the parts of `f`, and so on.
    let name = node.tag_name().name();
    let settings = child(node, &format!("{name}Pr"));
    let setting = |name: &str| settings.and_then(|settings| val(settings, name));
    match name {
        "r" => run(node),
        "f" => match setting("type") {
            Some("noBar") => format!("\\binom{{{}}}{{{}}}", part("num"), part("den")),
            Some("lin" | "skw") => format!("{{{}}} / {{{}}}", part("num"), part("den")),
            _ => format!("\\frac{{{}}}{{{}}}", part("num"), part("den")),
        },
        "sSup" => format!("{{{}}}^{{{}}}", part("e"), part("sup")),
        "sSub" => format!("{{{}}}_{{{}}}", part("e"), part("sub")),
        "sSubSup" => format!("{{{}}}_{{{}}}^{{{}}}", part("e"), part("sub"), part("sup")),
        "sPre" => format!(
            "{{}}_{{{}}}^{{{}}} {{{}}}",
            part("sub"),
            part("sup"),
            part("e")
        ),
        "rad" => match part("deg") {
            degree if degree.is_empty() => format!("\\sqrt{{{}}}", part("e")),
            degree => format!("\\sqrt[{degree}]{{{}}}", part("e")),
        },
        "nary" => {
            let mut out = escape(setting("chr").unwrap_or("∫"));
            for (mark, limit) in [('_', part("sub")), ('^', part("sup"))] {
                if !limit.is_empty() {
                    let _ = write!(out, "{mark}{{{limit}}}");
                }
            }
            format!("{out} {}", part("e"))
        }
        "d" => {
            let open = setting("begChr").unwrap_or("(");
            let close = setting("endChr").unwrap_or(")");
            let between = format!(" {} ", escape(setting("sepChr").unwrap_or("|")));
            format!(
                "\\left{} {} \\right{}",
                delimiter(open),
                parts("e").join(&between),
                delimiter(close)
            )
        }
        "func" => format!("{} {}", function(node, depth), part("e")),
        "limLow" => format!("\\underset{{{}}}{{{}}}", part("lim"), part("e")),
        "limUpp" => format!("\\overset{{{}}}{{{}}}", part("lim"), part("e")),
        "acc" | "groupChr" => {
            let fallback = if name == "acc" { "\u{302}" } else { "⏟" };
            match setting("chr").unwrap_or(fallback) {
                "⏟" => format!("\\underbrace{{{}}}", part("e")),
                mark => match accent(mark) {
                    Some(accent) => format!("\\{accent}{{{}}}", part("e")),
                    None => format!("\\overset{{{}}}{{{}}}", escape(mark), part("e")),
                },
            }
        }
        "bar" if setting("pos") == Some("top") => format!("\\overline{{{}}}", part("e")),
        "bar" => format!("\\underline{{{}}}", part("e")),
        "m" => {
            let rows: Vec<String> = node
                .children()
                .filter(|child| child.tag_name().name() == "mr")
                .map(|row| {
                    let cells: Vec<String> = row
                        .children()
                        .filter(|child| child.tag_name().name() == "e")
                        .map(|cell| sequence(cell, depth + 1))
                        .collect();
                    cells.join(" & ")
                })
                .collect();
            format!("\\begin{{matrix}} {} \\end{{matrix}}", rows.join(" \\\\ "))
        }
        "eqArr" => format!(
            "\\begin{{aligned}} {} \\end{{aligned}}",
            parts("e").join(" \\\\ ")
        ),
        "phant" => String::new(),
        _ if name.ends_with("Pr") => String::new(),
        _ => sequence(node, depth),
    }
}

fn run(run: Node<'_, '_>) -> String {
    let text: String = run
        .children()
        .filter(|child| child.tag_name().name() == "t")
        .filter_map(|text| text.text())
        .collect();
    let Some(settings) = child(run, "rPr") else {
        return escape(&text);
    };
    if child(settings, "nor").is_some() {
        return format!("\\text{{{}}}", escape(&text));
    }
    let variant = match (val(settings, "scr"), val(settings, "sty")) {
        (Some("double-struck"), _) => "double-struck",
        (Some("script"), _) => "script",
        (Some("fraktur"), _) => "fraktur",
        (_, Some("b" | "bi")) => "bold",
        (_, Some("p")) if text.chars().all(char::is_alphabetic) => "normal",
        _ => return escape(&text),
    };
    identifier(text.trim(), Some(variant))
}

/// The name of a function, with its limits when it has any.
fn function(node: Node<'_, '_>, depth: usize) -> String {
    let Some(name) = child(node, "fName") else {
        return String::new();
    };
    let plain = |node: Node<'_, '_>| {
        let text: String = node
            .descendants()
            .filter(|child| child.tag_name().name() == "t")
            .filter_map(|text| text.text())
            .collect();
        text.trim().to_string()
    };
    for (place, mark) in [("limLow", '_'), ("limUpp", '^')] {
        if let Some(limits) = child(name, place)
            && let (Some(base), Some(limit)) = (child(limits, "e"), child(limits, "lim"))
        {
            return format!(
                "\\operatorname*{{{}}}{mark}{{{}}}",
                escape(&plain(base)),
                sequence(limit, depth + 1)
            );
        }
    }
    let text = plain(name);
    if text.chars().all(char::is_alphabetic) && !text.is_empty() {
        return format!("\\operatorname{{{text}}}");
    }
    sequence(name, depth + 1)
}

fn delimiter(mark: &str) -> String {
    match mark {
        "" => ".".to_string(),
        "{" | "}" => format!("\\{mark}"),
        "‖" => "\\|".to_string(),
        _ => mark.chars().take(1).collect(),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn latex(omml: &str) -> String {
        let source = format!("<m:oMath xmlns:m='m'>{omml}</m:oMath>");
        let document = roxmltree::Document::parse(&source).expect("xml");
        to_latex(document.root_element())
    }

    fn r(text: &str) -> String {
        format!("<m:r><m:t>{text}</m:t></m:r>")
    }

    #[test]
    fn formulas_become_latex() {
        let (a, b, x) = (r("a"), r("b"), r("x"));
        for (omml, expected) in [
            (
                format!("<m:f><m:fPr/><m:num>{a}</m:num><m:den>{b}</m:den></m:f>"),
                "\\frac{a}{b}",
            ),
            (
                format!(
                    "<m:sSubSup><m:e>{x}</m:e><m:sub>{a}</m:sub><m:sup>{b}</m:sup></m:sSubSup>"
                ),
                "{x}_{a}^{b}",
            ),
            (
                format!(
                    "<m:nary><m:naryPr><m:chr m:val='∑'/></m:naryPr><m:sub>{a}</m:sub><m:sup>{b}</m:sup><m:e>{x}</m:e></m:nary>"
                ),
                "∑_{a}^{b} x",
            ),
            (
                format!(
                    "<m:d><m:dPr><m:begChr m:val='{{'/><m:endChr m:val=''/></m:dPr><m:e><m:eqArr><m:e>{a}</m:e><m:e>{b}</m:e></m:eqArr></m:e></m:d>"
                ),
                "\\left\\{ \\begin{aligned} a \\\\ b \\end{aligned} \\right.",
            ),
            (
                format!(
                    "<m:func><m:fName><m:limLow><m:e>{}</m:e><m:lim>{x}</m:lim></m:limLow></m:fName><m:e>{a}</m:e></m:func>",
                    r("lim")
                ),
                "\\operatorname*{lim}_{x} a",
            ),
            (
                format!(
                    "<m:rad><m:radPr><m:degHide m:val='1'/></m:radPr><m:deg/><m:e>{x}</m:e></m:rad>"
                ),
                "\\sqrt{x}",
            ),
            (
                format!("<m:acc><m:accPr><m:chr m:val='\u{303}'/></m:accPr><m:e>{x}</m:e></m:acc>"),
                "\\tilde{x}",
            ),
            (
                "<m:r><m:rPr><m:nor/></m:rPr><m:t>if so</m:t></m:r><m:f/>".to_string(),
                "\\text{if so} \\frac{}{}",
            ),
        ] {
            assert_eq!(latex(&omml), expected, "{omml}");
        }
    }
}
