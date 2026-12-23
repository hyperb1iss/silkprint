//! Code syntax highlighting for the terminal.
//!
//! syntect is used only as a *tokenizer*: it parses code into `TextMate` scope
//! stacks, which we classify into the 16 [`SyntaxRole`]s shared with the
//! theme's `[syntax]` section (via the same `TOKEN_SCOPE_MAP` the tmTheme
//! generator uses). Concrete colors are applied later by
//! [`ContentStyleResolver`](super::style::ContentStyleResolver), so code
//! coloring is driven by the silkprint theme — the same source of truth as the
//! PDF — and a live theme switch needs no re-tokenization.

use std::borrow::Cow;
use std::sync::{Mutex, OnceLock, PoisonError};

use syntect::highlighting::ScopeSelectors;
use syntect::parsing::{ParseState, ScopeStack, SyntaxSet};

use crate::render::tripwire;
use crate::theme::syntax::TOKEN_SCOPE_MAP;

use super::model::{Mods, RenderedDoc, Role, Span, SyntaxRole};

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

/// Selectors for each named role, in `TOKEN_SCOPE_MAP` order. Built once.
fn role_selectors() -> &'static [(SyntaxRole, ScopeSelectors)] {
    static SELECTORS: OnceLock<Vec<(SyntaxRole, ScopeSelectors)>> = OnceLock::new();
    SELECTORS.get_or_init(|| {
        let diff = [
            (SyntaxRole::Inserted, "markup.inserted"),
            (SyntaxRole::Deleted, "markup.deleted"),
        ];
        let diff = diff.map(|(role, scope)| scope.parse().ok().map(|selector| (role, selector)));
        TOKEN_SCOPE_MAP
            .iter()
            .filter_map(|(name, scopes)| {
                let role = role_from_name(name)?;
                let selector = scopes.join(", ").parse::<ScopeSelectors>().ok()?;
                Some((role, selector))
            })
            .chain(diff.into_iter().flatten())
            .collect()
    })
}

fn role_from_name(name: &str) -> Option<SyntaxRole> {
    Some(match name {
        "keyword" => SyntaxRole::Keyword,
        "string" => SyntaxRole::String,
        "number" => SyntaxRole::Number,
        "function" => SyntaxRole::Function,
        "type" => SyntaxRole::Type,
        "comment" => SyntaxRole::Comment,
        "constant" => SyntaxRole::Constant,
        "boolean" => SyntaxRole::Boolean,
        "operator" => SyntaxRole::Operator,
        "property" => SyntaxRole::Property,
        "tag" => SyntaxRole::Tag,
        "attribute" => SyntaxRole::Attribute,
        "variable" => SyntaxRole::Variable,
        "builtin" => SyntaxRole::Builtin,
        "punctuation" => SyntaxRole::Punctuation,
        "escape" => SyntaxRole::Escape,
        // "text" classifies as the default; skip so it never out-ranks a real match.
        _ => return None,
    })
}

/// Classify a scope stack into a [`SyntaxRole`], picking the highest-power match.
fn classify(stack: &ScopeStack) -> SyntaxRole {
    // What decides is close by. Data nested thousands of levels deep would
    // otherwise take forever.
    let scopes = stack.as_slice();
    let scopes = &scopes[scopes.len().saturating_sub(64)..];
    let mut best: Option<(SyntaxRole, f64)> = None;
    for (role, selector) in role_selectors() {
        if let Some(power) = selector.does_match(scopes) {
            let power = power.0;
            if best.is_none_or(|(_, p)| power > p) {
                best = Some((*role, power));
            }
        }
    }
    best.map_or(SyntaxRole::Text, |(role, _)| role)
}

/// Code as one list of spans per source line.
pub type CodeLines = Vec<Vec<Span>>;

/// Split code into lines without highlighting it.
pub fn plain_block(code: &str) -> CodeLines {
    code.split_inclusive('\n')
        .map(|line| {
            let line = line.strip_suffix('\n').unwrap_or(line);
            if line.is_empty() {
                Vec::new()
            } else {
                vec![syntax_span(line, SyntaxRole::Text)]
            }
        })
        .collect()
}

/// The text of a code block, as [`highlight_block`] takes it.
pub fn code_text(lines: &[Vec<Span>]) -> String {
    let mut out = String::new();
    for line in lines {
        out.extend(line.iter().map(|span| span.text.as_str()));
        out.push('\n');
    }
    out
}

/// Highlight every code block in a document. Languages differ a lot in how
/// long their grammars take to compile, so blocks are spread over threads.
pub fn highlight_document(doc: &mut RenderedDoc) {
    let blocks = doc.code_blocks_mut();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let threads = threads.min(blocks.len());
    let blocks = Mutex::new(blocks.into_iter());
    let work = || {
        loop {
            let next = blocks.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some((lang, lines)) = next else { break };
            *lines = highlight_block(&code_text(lines), Some(lang));
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(work);
        }
        work();
    });
}

/// Highlight a code block into per-line spans tagged with [`SyntaxRole`].
///
/// Unknown languages (or plain text) yield a single `Text` span per line.
pub fn highlight_block(code: &str, lang: Option<&str>) -> CodeLines {
    let guarded = tripwire::defuse(lang.unwrap_or_default(), code);
    let mut lines = highlight_lines(&guarded, lang);
    if let Cow::Owned(_) = guarded {
        for line in &mut lines {
            for span in line.iter_mut() {
                span.text = span.text.replace(tripwire::INVISIBLE, "");
            }
            line.retain(|span| !span.text.is_empty());
        }
    }
    lines
}

fn highlight_lines(code: &str, lang: Option<&str>) -> CodeLines {
    let ss = syntax_set();
    let syntax = lang
        .and_then(|l| ss.find_syntax_by_token(l))
        .unwrap_or_else(|| ss.find_syntax_plain_text());

    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut out = Vec::new();

    for line in code.split_inclusive('\n') {
        let display_line = line.strip_suffix('\n').unwrap_or(line);
        let Ok(ops) = state.parse_line(line, ss) else {
            out.push(vec![syntax_span(display_line, SyntaxRole::Text)]);
            continue;
        };

        let mut spans = Vec::new();
        let mut last = 0;
        for (offset, op) in ops {
            if offset > last && offset <= line.len() {
                push_segment(&mut spans, &line[last..offset], &stack);
            }
            if stack.apply(&op).is_err() {
                // Corrupt op stream for this line: bail to plain text.
                spans.clear();
                spans.push(syntax_span(display_line, SyntaxRole::Text));
                last = line.len();
                break;
            }
            last = offset.min(line.len());
        }
        if last < line.len() {
            push_segment(&mut spans, &line[last..], &stack);
        }
        out.push(spans);
    }

    out
}

fn push_segment(spans: &mut Vec<Span>, text: &str, stack: &ScopeStack) {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.is_empty() {
        return;
    }
    spans.push(syntax_span(text, classify(stack)));
}

fn syntax_span(text: &str, role: SyntaxRole) -> Span {
    Span::new(text, Role::Syntax(role), Mods::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(code: &str, lang: &str) -> Vec<SyntaxRole> {
        highlight_block(code, Some(lang))
            .iter()
            .flatten()
            .filter_map(|span| match span.role {
                Role::Syntax(role) => Some(role),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn knows_languages_beyond_the_syntect_defaults() {
        for (lang, code) in [
            ("toml", "name = \"silk\""),
            ("typescript", "const a: string = 'b';"),
            ("dockerfile", "FROM rust:1"),
            ("kotlin", "val a = \"b\""),
            ("nix", "{ a = \"b\"; }"),
        ] {
            let roles = roles(code, lang);
            assert!(
                roles.iter().any(|role| *role != SyntaxRole::Text),
                "{lang}: {roles:?}"
            );
        }
    }

    #[test]
    fn javascript_with_a_comment_at_the_end_of_a_line_finishes() {
        for lang in ["js", "javascript", "html", "vue", "svelte"] {
            let code = "<script>\nx = 1  /* one */\na: 2\n  /* two\n  */\n</script>";
            let lines = highlight_block(code, Some(lang));
            assert_eq!(flatten(&lines), code, "{lang}");
        }
        let lines = highlight_block("val a: b@- c", Some("scala"));
        assert_eq!(flatten(&lines), "val a: b@- c");
    }

    #[test]
    fn diffs_show_what_came_and_went() {
        let roles = roles("-old\n+new\n", "diff");
        assert!(roles.contains(&SyntaxRole::Deleted), "{roles:?}");
        assert!(roles.contains(&SyntaxRole::Inserted), "{roles:?}");
    }

    fn flatten(lines: &[Vec<Span>]) -> String {
        lines
            .iter()
            .map(|line| line.iter().map(|s| s.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn highlights_rust_and_preserves_text() {
        let lines = highlight_block("fn main() {}\n", Some("rust"));
        assert_eq!(flatten(&lines).trim_end(), "fn main() {}");
        // The `fn` keyword should classify as Keyword, not Text.
        let has_keyword = lines
            .iter()
            .flatten()
            .any(|s| matches!(s.role, Role::Syntax(SyntaxRole::Keyword)));
        assert!(has_keyword, "expected a keyword token in `fn main`");
    }

    #[test]
    fn plain_text_for_unknown_language() {
        let lines = highlight_block("just words\n", Some("nonsense-lang"));
        assert_eq!(flatten(&lines).trim_end(), "just words");
    }

    #[test]
    fn preserves_content_exactly() {
        let code = "let x = 42;\nlet y = \"hi\";\n";
        let lines = highlight_block(code, Some("rust"));
        assert_eq!(flatten(&lines), "let x = 42;\nlet y = \"hi\";");
    }
}
