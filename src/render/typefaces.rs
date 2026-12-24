//! Which fonts a document gets, and which way its text runs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::theme::ResolvedTheme;
use crate::warnings::{SilkprintWarning, WarningCollector};

use super::frontmatter::FrontMatter;
use super::typst::Fonts;

/// The fonts for a theme, and the theme with those it gets in place of fonts
/// that nobody has. Typst would take any it finds, and not say so.
pub(super) fn of_theme(
    theme: &ResolvedTheme,
    font_dirs: &[PathBuf],
    warnings: &mut WarningCollector,
) -> (ResolvedTheme, Fonts) {
    let mut fonts = Fonts::load(font_dirs);
    let mut theme = theme.clone();
    if fonts.is_empty() {
        return (theme, fonts);
    }
    let mut settle = |name: &mut String, others: &[String], last: &str| {
        // The names of the theme's own fonts work as well.
        if matches!(name.as_str(), "" | "heading" | "body" | "mono") || fonts.add_family(name) {
            return;
        }
        let other = others.iter().find(|other| fonts.add_family(other));
        let fallback = other.map_or(last, String::as_str).to_string();
        let name = std::mem::replace(name, fallback.clone());
        warnings.push(SilkprintWarning::FontNotAvailable { name, fallback });
    };
    let tokens = &mut theme.tokens;
    let named = &mut tokens.fonts;
    settle(&mut named.heading, &named.heading_fallback, "Inter");
    settle(&mut named.body, &named.body_fallback, "Source Serif 4");
    settle(&mut named.mono, &named.mono_fallback, "JetBrains Mono");
    let (heading, body) = (named.heading.as_str(), named.body.as_str());
    settle(&mut tokens.table.header_font, &[], heading);
    settle(&mut tokens.title_page.title_font, &[], heading);
    settle(&mut tokens.description_list.term_font, &[], heading);
    settle(&mut tokens.images.caption_font, &[], body);
    (theme, fonts)
}

/// The fonts for a finished document and the drawings in it.
pub(super) fn of_document(
    typst_source: &str,
    front_matter: Option<&FrontMatter>,
    fonts: &Fonts,
    files: &[&HashMap<String, Vec<u8>>],
    warnings: &mut WarningCollector,
) -> Fonts {
    let is_drawing = |path: &str| Path::new(path).extension().is_some_and(|ext| ext == "svg");
    let drawings = files
        .iter()
        .flat_map(|files| files.iter())
        .filter(|(path, _)| is_drawing(path))
        .filter_map(|(_, data)| std::str::from_utf8(data).ok());
    let texts: Vec<&str> = std::iter::once(typst_source).chain(drawings).collect();

    let language = front_matter.and_then(|fields| fields.lang.as_ref());
    let language = language.map(|language| match &language.region {
        Some(region) => format!("{}-{region}", language.code),
        None => language.code.clone(),
    });
    let fonts = fonts.with_letters_of(texts.iter().copied(), language.as_deref());

    let missing = fonts.missing_letters(texts);
    if !missing.is_empty() {
        const SHOWN: usize = 12;
        let mut letters: Vec<String> = missing.iter().take(SHOWN).map(char::to_string).collect();
        if missing.len() > SHOWN {
            letters.push(format!("and {} more", missing.len() - SHOWN));
        }
        warnings.push(SilkprintWarning::LettersWithoutFont {
            letters: letters.join(" "),
        });
    }
    fonts
}

/// Typst code for the way the text runs.
///
/// Typst knows from the language which way a text runs. Most documents don't
/// name theirs, so this goes by the letters.
pub(super) fn direction(body: &str, front_matter: Option<&FrontMatter>) -> &'static str {
    if front_matter.is_some_and(|fields| fields.lang.is_some()) {
        return "";
    }
    let is_rtl = |c: char| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefe}');
    let letters = body.chars().filter(|c| c.is_alphabetic());
    let (rtl, all) = letters.fold((0_usize, 0_usize), |(rtl, all), c| {
        (rtl + usize::from(is_rtl(c)), all + 1)
    });
    // Such texts are full of links, code, and names in Latin letters.
    if rtl * 3 > all {
        "#set text(dir: rtl)\n"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ThemeSource;

    #[test]
    fn a_font_that_nobody_has_is_replaced_and_named() {
        let toml = "[meta]\nname = \"x\"\nextends = \"silk-light\"\n\
             [fonts]\nheading = \"No Such Font\"\nmono = \"inter\"\n\
             [table]\nheader_font = \"Nor This One\"\n";
        let mut warnings = WarningCollector::new();
        let source = ThemeSource::Inline(toml.to_string());
        let theme = crate::theme::load_theme(&source, &mut warnings).expect("a theme");
        let (theme, _) = of_theme(&theme, &[], &mut warnings);

        assert_eq!(theme.tokens.fonts.heading, "Inter");
        assert_eq!(theme.tokens.fonts.mono, "inter");
        assert_eq!(theme.tokens.table.header_font, "Inter");
        assert_eq!(theme.tokens.title_page.title_font, "heading");
        let said: Vec<String> = warnings
            .into_warnings()
            .iter()
            .map(ToString::to_string)
            .collect();
        let about_fonts = said.iter().filter(|it| it.starts_with("font '"));
        assert_eq!(about_fonts.count(), 2, "{said:?}");
        assert!(
            said.iter().any(|it| it.contains("No Such Font")),
            "{said:?}"
        );
    }

    #[test]
    fn themes_that_come_along_need_no_other_fonts() {
        for info in crate::theme::builtin::list_themes() {
            let source = ThemeSource::BuiltIn(info.name.to_string());
            let theme = crate::theme::load_theme(&source, &mut WarningCollector::new());
            let mut warnings = WarningCollector::new();
            of_theme(&theme.expect("a theme"), &[], &mut warnings);
            assert!(warnings.is_empty(), "{}", info.name);
        }
    }
}
