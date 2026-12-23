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

use std::collections::{HashMap, HashSet};

use crate::ThemeSource;
use crate::error::SilkprintError;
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
    let tokens = parse_theme_toml(&toml_source, source)?;

    // Build inheritance chain and merge
    let merged = resolve_inheritance(tokens, source)?;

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
                    name: name.clone(),
                    suggestions,
                }
            }),
        ThemeSource::Custom(path) => {
            std::fs::read_to_string(path).map_err(|e| SilkprintError::InputRead {
                path: path.display().to_string(),
                source: e,
            })
        }
        ThemeSource::Inline(toml_str) => Ok(toml_str.clone()),
    }
}

/// Parse a TOML string into `ThemeTokens`.
fn parse_theme_toml(
    toml_source: &str,
    source: &ThemeSource,
) -> Result<ThemeTokens, SilkprintError> {
    let invalid = |message: String, at: usize| {
        let src_name = match source {
            ThemeSource::BuiltIn(name) => format!("builtin:{name}"),
            ThemeSource::Custom(path) => path.display().to_string(),
            ThemeSource::Inline(_) => "inline".to_string(),
        };
        SilkprintError::ThemeInvalid {
            src: miette::NamedSource::new(src_name, toml_source.to_string()),
            span: (at, toml_source.len().min(at + 1) - at).into(),
            message,
        }
    };
    let theme: toml::Value =
        toml::from_str(toml_source).map_err(|e| invalid(format!("TOML parse error: {e}"), 0))?;
    if let Some(value) = suspicious_value(&theme) {
        return Err(invalid(
            format!("{value:?} is not something a theme can use"),
            toml_source.find(value).unwrap_or(0),
        ));
    }
    theme
        .try_into()
        .map_err(|e| invalid(format!("TOML parse error: {e}"), 0))
}

/// Find a value that means more than a color, a length or the name of a font.
///
/// Themes end up in Typst source and a document can bring its own, so none of
/// them may contain what it takes to call a function.
fn suspicious_value(theme: &toml::Value) -> Option<&str> {
    fn check(value: &toml::Value) -> Option<&str> {
        match value {
            toml::Value::String(text) => {
                let rest = text.strip_prefix('#').unwrap_or(text);
                let is_plain = |ch: char| !ch.is_control() && !"#\"\\`$()[]{};".contains(ch);
                (!rest.chars().all(is_plain)).then_some(text)
            }
            toml::Value::Array(values) => values.iter().find_map(check),
            toml::Value::Table(fields) => fields.values().find_map(check),
            _ => None,
        }
    }
    // Nobody prints what a theme says about itself.
    let sections = theme.as_table()?.iter().filter(|(name, _)| *name != "meta");
    sections.map(|(_, section)| section).find_map(check)
}

/// Build the inheritance chain and merge themes bottom-up.
///
/// Steps 1-5 from SPEC Section 5.5:
/// - Build chain via `extends` field
/// - Detect cycles
/// - Cap depth at 5
/// - Merge from deepest ancestor first
fn resolve_inheritance(
    tokens: ThemeTokens,
    source: &ThemeSource,
) -> Result<ThemeTokens, SilkprintError> {
    if tokens.meta.extends.is_empty() {
        return Ok(tokens);
    }

    // Build the inheritance chain
    let mut chain: Vec<ThemeTokens> = vec![tokens];
    let mut seen_names: HashSet<String> = HashSet::new();

    // Add the root theme name
    let root_name = chain[0].meta.name.clone();
    if !root_name.is_empty() {
        seen_names.insert(root_name);
    }

    loop {
        let current = chain.last().ok_or_else(|| SilkprintError::ThemeCycle {
            chain: "empty chain".to_string(),
        })?;
        let parent_name = current.meta.extends.clone();

        if parent_name.is_empty() {
            break;
        }

        // Cycle detection
        if seen_names.contains(&parent_name) {
            let names: Vec<String> = chain.iter().map(|t| t.meta.name.clone()).collect();
            return Err(SilkprintError::ThemeCycle {
                chain: format!("{} -> {parent_name}", names.join(" -> ")),
            });
        }

        // Depth check
        if chain.len() >= MAX_INHERITANCE_DEPTH {
            let names: Vec<String> = chain.iter().map(|t| t.meta.name.clone()).collect();
            return Err(SilkprintError::ThemeInheritanceDepth {
                chain: names.join(" -> "),
            });
        }

        // Load the parent theme
        let parent_source = ThemeSource::BuiltIn(parent_name.clone());
        let parent_toml =
            load_toml_source(&parent_source).map_err(|_| SilkprintError::ThemeNotFound {
                name: parent_name.clone(),
                suggestions: find_suggestions(&parent_name, &builtin::list_themes()),
            })?;
        let parent_tokens = parse_theme_toml(&parent_toml, source)?;

        seen_names.insert(parent_name);
        chain.push(parent_tokens);
    }

    // Merge from bottom up (deepest ancestor first)
    // The chain is [child, parent, grandparent, ...]
    // We reverse to get [grandparent, parent, child] and fold
    chain.reverse();
    let mut merged = chain.remove(0);
    for descendant in chain {
        merged = merge_tokens(merged, descendant);
    }

    Ok(merged)
}

/// Merge two theme token sets. The `child` overrides the `base` for any
/// non-default field. Array fields (fallback chains) are REPLACED, not appended.
#[allow(clippy::needless_pass_by_value)]
fn merge_tokens(base: ThemeTokens, child: ThemeTokens) -> ThemeTokens {
    // Re-serialize both to TOML Value, deep-merge, then deserialize back.
    // This handles all field types correctly without manual per-field logic.
    let base_val = toml::Value::try_from(&base);
    let child_val = toml::Value::try_from(&child);

    match (base_val, child_val) {
        (Ok(mut b), Ok(c)) => {
            deep_merge_toml(&mut b, &c);
            b.try_into().unwrap_or(child)
        }
        _ => child, // If serialization fails, child wins
    }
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
        ] {
            let error = load(field).expect_err(field).to_string();
            assert_eq!(error, "Invalid theme configuration", "{field}");
        }
        assert!(load("[fonts]\nbody = \"PT Serif Caption, 2nd ed.\"").is_ok());
    }
}
