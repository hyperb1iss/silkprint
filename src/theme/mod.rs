//! Theme engine — loading, inheritance, color resolution, and validation.
//!
//! Implements the full theme pipeline from SPEC Section 5.5:
//! TOML source -> parse -> inheritance chain -> merge -> color resolve ->
//! syntax fallback -> WCAG checks -> tmTheme generation -> `ResolvedTheme`.

pub mod builtin;
pub mod contrast;
pub mod syntax;
pub mod tmtheme;
pub mod tokens;

use std::collections::HashMap;

use crate::ThemeSource;
use crate::error::{SilkprintError, printable, printable_source};
use crate::warnings::WarningCollector;

use self::tokens::{SyntaxTokens, ThemeTokens};

/// Maximum depth for theme inheritance chains.
const MAX_INHERITANCE_DEPTH: usize = 5;

/// A fully resolved theme with all color references replaced with hex values,
/// inheritance merged, and syntax highlighting ready.
#[derive(Debug, Clone)]
pub struct ResolvedTheme {
    pub tokens: ThemeTokens,
    pub tmtheme_xml: String,
}

/// Load and resolve a theme from the given source.
///
/// This is the main entry point for the theme engine. It:
/// 1. Parses the TOML source
/// 2. Builds and resolves the inheritance chain
/// 3. Resolves all color references
/// 4. Applies syntax fallbacks from base themes
/// 5. Runs WCAG contrast checks (warnings)
/// 6. Generates tmTheme XML for Typst
pub fn load_theme(
    source: &ThemeSource,
    warnings: &mut WarningCollector,
) -> Result<ResolvedTheme, SilkprintError> {
    let toml_source = load_toml_source(source)?;
    let theme = parse_theme_toml(&toml_source, source)?;

    // Build inheritance chain and merge
    let merged = resolve_inheritance(theme)?;
    if let Some((value, message)) = unknown_color(&merged) {
        let at = toml_source.find(&format!("\"{value}\"")).unwrap_or(0);
        return Err(invalid_theme(source, &toml_source, at, message));
    }
    let merged: ThemeTokens = merged
        .try_into()
        .map_err(|e| invalid_theme(source, &toml_source, 0, format!("TOML parse error: {e}")))?;

    // Resolve colors: two-level resolution within [colors], then all fields
    let resolved = resolve_all_colors(merged);

    // Apply syntax fallbacks if no syntax was defined in the chain
    let resolved = apply_syntax_fallback(resolved)?;

    // Run WCAG contrast checks
    run_contrast_checks(&resolved, warnings);

    // Generate tmTheme XML
    let syntax_background = resolve_color_ref(&resolved.syntax.background, &resolved.colors);
    let syntax_foreground = resolve_color_ref(&resolved.syntax.text.color, &resolved.colors);
    let syntax_styles = syntax::resolve_syntax_tokens(&resolved.syntax, &resolved.colors);
    let tmtheme_xml = tmtheme::generate_tmtheme(
        &resolved.meta.name,
        &syntax_background,
        &syntax_foreground,
        &syntax_styles,
    );

    Ok(ResolvedTheme {
        tokens: resolved,
        tmtheme_xml,
    })
}

/// Load raw TOML source string from the theme source.
fn load_toml_source(source: &ThemeSource) -> Result<String, SilkprintError> {
    match source {
        ThemeSource::BuiltIn(name) => builtin::get_builtin_theme(name)
            .map(String::from)
            .ok_or_else(|| {
                let available = builtin::list_themes();
                let suggestions = find_suggestions(name, &available);
                SilkprintError::ThemeNotFound {
                    name: printable(name),
                    suggestions,
                }
            }),
        ThemeSource::Custom(path) => {
            std::fs::read_to_string(path).map_err(|e| SilkprintError::InputRead {
                path: crate::error::printable(path.display()),
                source: e,
            })
        }
        ThemeSource::Inline(toml_str) => Ok(toml_str.clone()),
    }
}

/// Parse a theme, and refuse one with anything in it that could be code.
fn parse_theme_toml(
    toml_source: &str,
    source: &ThemeSource,
) -> Result<toml::Value, SilkprintError> {
    let theme: toml::Value = toml::from_str(toml_source).map_err(|error| {
        let at = error.span().map_or(0, |span| span.start);
        invalid_theme(source, toml_source, at, printable(error.message()))
    })?;
    if let Some(value) = suspicious_value(&theme) {
        let at = toml_source.find(value).unwrap_or(0);
        let message = format!("{value:?} is not something a theme can use");
        return Err(invalid_theme(source, toml_source, at, message));
    }
    Ok(theme)
}

fn invalid_theme(
    source: &ThemeSource,
    toml_source: &str,
    at: usize,
    message: String,
) -> SilkprintError {
    let src_name = match source {
        ThemeSource::BuiltIn(name) => format!("builtin:{name}"),
        ThemeSource::Custom(path) => path.display().to_string(),
        ThemeSource::Inline(_) => "inline".to_string(),
    };
    SilkprintError::ThemeInvalid {
        src: miette::NamedSource::new(printable(src_name), printable_source(toml_source)),
        span: (at, toml_source.len().min(at + 1) - at).into(),
        message,
    }
}

/// Find a value that means more than a color, a length or the name of a font.
///
/// Themes end up in Typst source and a document can bring its own, so none of
/// them may contain what it takes to call a function, end a string, or start a
/// comment that the document's text could close.
fn suspicious_value(theme: &toml::Value) -> Option<&str> {
    fn check(value: &toml::Value) -> Option<&str> {
        match value {
            toml::Value::String(text) => {
                let rest = text.strip_prefix('#').unwrap_or(text);
                let is_plain = |ch: char| !ch.is_control() && !"#\"\\`$*()[]{};".contains(ch);
                let is_fine = rest.chars().all(is_plain) && !rest.contains("//");
                (!is_fine).then_some(text)
            }
            toml::Value::Array(values) => values.iter().find_map(check),
            toml::Value::Table(fields) => fields.values().find_map(check),
            _ => None,
        }
    }
    let harmless = |section: &str, field: &str| {
        // Nobody prints what a theme says about itself, and page numbers can
        // have brackets around them.
        section == "meta" || (section, field) == ("page_numbers", "format")
    };
    theme.as_table()?.iter().find_map(|(name, section)| {
        let Some(fields) = section.as_table() else {
            return check(section);
        };
        let fields = fields.iter().filter(|(field, _)| !harmless(name, field));
        fields.map(|(_, value)| value).find_map(check)
    })
}

/// Find a color that is neither written out nor in `[colors]`, and say so.
fn unknown_color(theme: &toml::Value) -> Option<(&str, String)> {
    fn find<'a>(
        section: &str,
        fields: &'a toml::Table,
        known: &HashMap<String, String>,
    ) -> Option<(&'a str, String)> {
        fields.iter().find_map(|(name, value)| match value {
            toml::Value::Table(inner) => find(&format!("{section}.{name}"), inner, known),
            toml::Value::String(color) => {
                let is_color = section == "colors"
                    || name == "fill"
                    || name.ends_with("color")
                    || name.ends_with("background");
                let is_known =
                    color.is_empty() || contrast::is_hex(&resolve_color_ref(color, known));
                let similar = || {
                    known
                        .keys()
                        .map(|key| (levenshtein_distance(key, color), key))
                        .min()
                        .filter(|(distance, _)| *distance <= 2)
                        .map(|(_, key)| format!(", did you mean \"{key}\"?"))
                };
                (is_color && !is_known).then(|| {
                    let hint = similar().unwrap_or_default();
                    let message = format!(
                        "[{section}] {name} is neither in [colors] nor like \"#7fd1c7\"{hint}"
                    );
                    (color.as_str(), printable(message))
                })
            }
            _ => None,
        })
    }
    let theme = theme.as_table()?;
    let sections = || {
        let sections = theme.iter().filter(|(name, _)| *name != "meta");
        sections.filter_map(|(name, section)| Some((name.as_str(), section.as_table()?)))
    };
    let colors = || sections().filter(|(name, _)| *name == "colors");
    let known = colors()
        .flat_map(|(_, colors)| colors)
        .filter_map(|(name, color)| Some((name.clone(), color.as_str()?.to_string())))
        .collect();
    let known = resolve_color_table(&known);
    // What is wrong in there is wrong wherever its name is used.
    colors()
        .chain(sections())
        .find_map(|(name, fields)| find(name, fields, &known))
}

/// Build the inheritance chain and merge themes bottom-up.
///
/// Steps 1-5 from SPEC Section 5.5:
/// - Build chain via `extends` field
/// - Detect cycles
/// - Cap depth at 5
/// - Merge from deepest ancestor first
///
/// Themes are merged as they were written, because a theme that extends another
/// says only what's different.
fn resolve_inheritance(theme: toml::Value) -> Result<toml::Value, SilkprintError> {
    let about = |theme: &toml::Value, field: &str| {
        let value = theme.get("meta").and_then(|meta| meta.get(field));
        value.and_then(toml::Value::as_str).map(str::to_owned)
    };
    let mut names = vec![about(&theme, "name").unwrap_or_default()];
    let mut chain = vec![theme];

    while let Some(parent) = chain.last().and_then(|theme| about(theme, "extends"))
        && !parent.is_empty()
    {
        if names.contains(&parent) {
            return Err(SilkprintError::ThemeCycle {
                chain: printable(format!("{} -> {parent}", names.join(" -> "))),
            });
        }
        if chain.len() >= MAX_INHERITANCE_DEPTH {
            return Err(SilkprintError::ThemeInheritanceDepth {
                chain: printable(names.join(" -> ")),
            });
        }
        let source = ThemeSource::BuiltIn(parent.clone());
        chain.push(parse_theme_toml(&load_toml_source(&source)?, &source)?);
        names.push(parent);
    }

    // From the deepest ancestor to the theme itself.
    let merged = chain.into_iter().rev().reduce(|mut base, theme| {
        deep_merge_toml(&mut base, &theme);
        base
    });
    Ok(merged.unwrap_or_else(|| toml::Value::Table(toml::Table::new())))
}

/// Deep-merge TOML values. `overlay` values override `base` values.
/// Tables are merged recursively. All other types: overlay replaces base.
fn deep_merge_toml(base: &mut toml::Value, overlay: &toml::Value) {
    match (base, overlay) {
        (toml::Value::Table(base_table), toml::Value::Table(overlay_table)) => {
            for (key, overlay_val) in overlay_table {
                if let Some(base_val) = base_table.get_mut(key) {
                    // Recursive merge for nested tables
                    if base_val.is_table() && overlay_val.is_table() {
                        deep_merge_toml(base_val, overlay_val);
                    } else {
                        // Overlay always wins for non-table values
                        *base_val = overlay_val.clone();
                    }
                } else {
                    base_table.insert(key.clone(), overlay_val.clone());
                }
            }
        }
        (base, overlay) => {
            *base = overlay.clone();
        }
    }
}

/// Two-level color resolution.
///
/// Pass 1: Resolve aliases within `[colors]` (one color referencing another).
/// Pass 2: Resolve all semantic/component color fields against the resolved table.
fn resolve_all_colors(mut tokens: ThemeTokens) -> ThemeTokens {
    // Pass 1: Resolve intra-colors references
    let resolved_colors = resolve_color_table(&tokens.colors);
    tokens.colors = resolved_colors;

    // Pass 2: Resolve all color fields throughout the token tree
    tokens.resolve_color_refs();

    tokens
}

/// Resolve aliases within the `[colors]` table itself.
///
/// A color value can reference another color key (e.g., `surface = "cream"`).
/// We iterate until stable (max 10 passes to prevent infinite loops).
fn resolve_color_table(colors: &HashMap<String, String>) -> HashMap<String, String> {
    let mut resolved = colors.clone();
    for _pass in 0..10 {
        let mut changed = false;
        let snapshot = resolved.clone();
        for value in resolved.values_mut() {
            if !value.starts_with('#')
                && !value.is_empty()
                && let Some(target) = snapshot.get(value.as_str())
                && target != value
            {
                *value = target.clone();
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    resolved
}

/// Resolve a single color reference against the colors table.
/// Returns the hex value if found, or the original string if not.
fn resolve_color_ref(value: &str, colors: &HashMap<String, String>) -> String {
    if value.is_empty() || value.starts_with('#') {
        return value.to_string();
    }
    colors
        .get(value)
        .cloned()
        .unwrap_or_else(|| value.to_string())
}

/// Apply base syntax fallback if no syntax tokens were defined in the chain.
///
/// Per SPEC 5.5 step 7: if the final merged theme has no syntax definitions,
/// inherit from `_base-syntax-light` or `_base-syntax-dark` based on variant.
fn apply_syntax_fallback(mut tokens: ThemeTokens) -> Result<ThemeTokens, SilkprintError> {
    if has_syntax_tokens(&tokens.syntax) {
        return Ok(tokens);
    }

    let base_toml = match tokens.meta.variant.as_str() {
        "dark" => builtin::BASE_SYNTAX_DARK_TOML,
        _ => builtin::BASE_SYNTAX_LIGHT_TOML,
    };

    // Parse only the syntax section from the base theme
    let base: ThemeTokens =
        toml::from_str(base_toml).map_err(|e| SilkprintError::ThemeInvalid {
            src: miette::NamedSource::new("base-syntax", base_toml.to_string()),
            span: (0, 1).into(),
            message: format!("Base syntax theme parse error: {e}"),
        })?;

    tokens.syntax = base.syntax;
    Ok(tokens)
}

/// Check if syntax tokens have any meaningful content.
///
/// Returns `true` if at least one syntax token has a non-empty color,
/// indicating the theme (or its ancestors) defined syntax highlighting.
fn has_syntax_tokens(syntax: &SyntaxTokens) -> bool {
    !syntax.keyword.color.is_empty()
        || !syntax.string.color.is_empty()
        || !syntax.function.color.is_empty()
        || !syntax.comment.color.is_empty()
}

/// Run WCAG contrast checks and emit warnings.
///
/// Per SPEC 5.5 step 10: checks ~12 foreground/background pairs.
#[allow(clippy::too_many_lines)]
fn run_contrast_checks(tokens: &ThemeTokens, warnings: &mut WarningCollector) {
    let page_bg = &tokens.page.background;
    let code_bg = &tokens.code_block.background;

    // Pairs: (element name, foreground, background, minimum ratio)
    let checks: &[(&str, &str, &str, f64)] = &[
        // Body text vs page background (AA: 4.5:1)
        ("body text", &tokens.text.color, page_bg, 4.5),
        // Heading text vs page background (3:1 large text)
        ("headings", &tokens.headings.color, page_bg, 3.0),
        // Link color vs page background (4.5:1)
        ("links", &tokens.links.color, page_bg, 4.5),
        // Blockquote text vs page background (4.5:1)
        (
            "blockquote text",
            &tokens.blockquote.text_color,
            page_bg,
            4.5,
        ),
        // Table header text vs header background (4.5:1)
        (
            "table header",
            if tokens.table.header_text_color.is_empty() {
                &tokens.headings.color
            } else {
                &tokens.table.header_text_color
            },
            &tokens.table.header_background,
            4.5,
        ),
        // Caption/footnote text vs page background (4.5:1)
        ("caption text", &tokens.images.caption_color, page_bg, 4.5),
        (
            "footnote numbers",
            &tokens.footnotes.number_color,
            page_bg,
            4.5,
        ),
        // Page number color vs page background (3:1)
        ("page numbers", &tokens.page_numbers.color, page_bg, 3.0),
    ];

    for (element, fg, bg, minimum) in checks {
        if fg.is_empty() || bg.is_empty() {
            continue;
        }
        if let Some(warning) = contrast::check_contrast(element, fg, bg, *minimum) {
            warnings.push(warning);
        }
    }

    // Syntax token colors vs syntax background (4.5:1 each)
    // Prefer syntax.background when set, fall back to code_block.background
    let syntax_bg = if tokens.syntax.background.is_empty() {
        code_bg
    } else {
        &tokens.syntax.background
    };
    let syntax_checks: &[(&str, &str)] = &[
        ("syntax: text", &tokens.syntax.text.color),
        ("syntax: keyword", &tokens.syntax.keyword.color),
        ("syntax: string", &tokens.syntax.string.color),
        ("syntax: number", &tokens.syntax.number.color),
        ("syntax: function", &tokens.syntax.function.color),
        ("syntax: type", &tokens.syntax.type_.color),
        ("syntax: comment", &tokens.syntax.comment.color),
        ("syntax: constant", &tokens.syntax.constant.color),
        ("syntax: boolean", &tokens.syntax.boolean.color),
        ("syntax: operator", &tokens.syntax.operator.color),
        ("syntax: property", &tokens.syntax.property.color),
        ("syntax: tag", &tokens.syntax.tag.color),
        ("syntax: attribute", &tokens.syntax.attribute.color),
        ("syntax: variable", &tokens.syntax.variable.color),
        ("syntax: builtin", &tokens.syntax.builtin.color),
        ("syntax: punctuation", &tokens.syntax.punctuation.color),
        ("syntax: escape", &tokens.syntax.escape.color),
    ];

    for (element, fg) in syntax_checks {
        if fg.is_empty() || syntax_bg.is_empty() {
            continue;
        }
        if let Some(warning) = contrast::check_contrast(element, fg, syntax_bg, 4.5) {
            warnings.push(warning);
        }
    }
}

/// Find similar theme names for error suggestions.
fn find_suggestions(name: &str, themes: &[builtin::ThemeInfo]) -> String {
    let name_lower = name.to_lowercase();
    let mut matches: Vec<&str> = themes
        .iter()
        .filter(|t| {
            let t_lower = t.name.to_lowercase();
            t_lower.contains(&name_lower)
                || name_lower.contains(&t_lower)
                || levenshtein_distance(&name_lower, &t_lower) <= 3
        })
        .map(|t| t.name)
        .collect();

    if matches.is_empty() {
        // Fall back to showing first few themes
        matches = themes.iter().take(5).map(|t| t.name).collect();
    }

    matches.join(", ")
}

/// Simple Levenshtein distance for fuzzy theme name matching.
fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();

    let mut dp = vec![vec![0usize; n + 1]; m + 1];

    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate().take(n + 1) {
        *cell = j;
    }

    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }

    dp[m][n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_themes_warn_about_nothing() {
        for theme in builtin::list_themes() {
            let mut warnings = WarningCollector::new();
            load_theme(&ThemeSource::BuiltIn(theme.name.to_string()), &mut warnings)
                .expect("built-in theme");
            let messages: Vec<String> = warnings
                .warnings()
                .iter()
                .map(ToString::to_string)
                .collect();
            assert_eq!(messages, Vec::<String>::new(), "{}", theme.name);
        }
    }

    #[test]
    fn themes_cannot_bring_code() {
        let load = |field: &str| {
            let theme = ThemeSource::Inline(format!("[meta]\nname = \"t\"\n{field}"));
            load_theme(&theme, &mut WarningCollector::new())
        };
        for field in [
            "[fonts]\nbody = \"x\\\", y: #read(1)\"",
            "[page]\nbackground = \"#fff#\"",
            "[text]\nparagraph_gap = \"read(1)\"",
            "[code_block]\nborder_radius = \"{0pt}\"",
            "[fonts]\nbody_fallback = [\"Inter\", \"a\\nb\"]",
            "[footnotes]\ntext_size = \"9pt /*\"",
            "[footnotes]\ntext_size = \"9pt */\"",
            "[footnotes]\ntext_size = \"9pt //\"",
        ] {
            let error = load(field).expect_err(field).to_string();
            assert_eq!(error, "Invalid theme configuration", "{field}");
        }
        assert!(load("[fonts]\nbody = \"PT Serif Caption, 2nd ed.\"").is_ok());
        assert!(load("[page_numbers]\nformat = \"(1 / 1)\"").is_ok());
    }

    #[test]
    fn misspelled_colors_are_pointed_out() {
        let load = |rest: &str| {
            let theme = format!("[meta]\nname = \"Mine\"\nextends = \"nord\"\n{rest}");
            load_theme(&ThemeSource::Inline(theme), &mut WarningCollector::new())
        };
        for (rest, expected) in [
            (
                "[headings.h2]\ncolor = \"nord88\"",
                "[headings.h2] color is neither in [colors] nor like \"#7fd1c7\", did you mean \"nord8\"?",
            ),
            (
                "[highlight]\nfill = \"chartreuse\"",
                "[highlight] fill is neither in [colors] nor like \"#7fd1c7\"",
            ),
            (
                "[colors]\nnord8 = \"#12345\"",
                "[colors] nord8 is neither in [colors] nor like \"#7fd1c7\"",
            ),
        ] {
            let Err(SilkprintError::ThemeInvalid { message, span, .. }) = load(rest) else {
                panic!("{rest} should not load");
            };
            assert_eq!(message, expected);
            assert!(span.offset() > 40, "{rest}: {span:?}");
        }
        assert!(load("[headings.h2]\ncolor = \"nord8\"").is_ok());
        assert!(load("[links]\ncolor = \"\"").is_ok());
    }

    #[test]
    fn a_theme_that_extends_another_says_only_what_differs() {
        let theme = |fields: &str| {
            let toml = format!("[meta]\nname = \"mine\"\nextends = \"nord\"\n{fields}");
            let mut warnings = WarningCollector::new();
            load_theme(&ThemeSource::Inline(toml), &mut warnings).map(|theme| theme.tokens)
        };
        let nord = load_theme(
            &ThemeSource::BuiltIn("nord".to_string()),
            &mut WarningCollector::new(),
        );
        let nord = nord.expect("built-in theme").tokens;
        let mine = theme("[links]\ncolor = \"#ff00aa\"").expect("theme");
        assert_eq!(mine.links.color, "#ff00aa");
        assert_eq!(mine.links.underline, nord.links.underline);
        assert_eq!(mine.text.color, nord.text.color);
        assert_eq!(mine.font_sizes.h1, nord.font_sizes.h1);
        assert_eq!(mine.meta.name, "mine");
    }
}
