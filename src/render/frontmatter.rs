use serde_yaml_ng::{Mapping, Value};

use crate::PaperSize;
use crate::error::{SilkprintError, printable_source};
use crate::warnings::{SilkprintWarning, WarningCollector};

/// Metadata from the top of a Markdown document.
///
/// Every program that keeps front matter in Markdown has fields of its own, and
/// its own idea of what goes in the common ones. None of that is a reason not to
/// show the document, so what can't be used is noted and left out.
#[derive(Debug, Clone, Default)]
pub struct FrontMatter {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    /// Several authors are separated by commas.
    pub author: Option<String>,
    pub date: Option<String>,
    pub lang: Option<Language>,
    pub theme: Option<String>,
    pub paper: Option<PaperSize>,
    pub toc: Option<bool>,
    /// At least 1.
    pub toc_depth: Option<u8>,

    /// Fields that mean nothing here.
    pub unknown: Vec<String>,
    /// Fields with a value that makes no sense.
    pub invalid: Vec<String>,
}

/// A language the way Typst wants it: `pt` and `BR` for `pt-BR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    pub code: String,
    pub region: Option<String>,
}

impl Language {
    fn parse(tag: &str) -> Option<Self> {
        let is_word = |part: &str| part.bytes().all(|byte| byte.is_ascii_alphabetic());
        let mut parts = tag.trim().split(['-', '_']);
        let code = parts
            .next()
            .filter(|code| matches!(code.len(), 2 | 3) && is_word(code))?;
        // There can be a script in between, as in `zh-Hant-TW`.
        let region = parts.clone().find(|part| part.len() == 2 && is_word(part));
        // Typst has no names for scripts, only for countries that use them.
        let is_traditional = parts.any(|part| part.eq_ignore_ascii_case("hant"));
        let region = region.or(is_traditional.then_some("tw"));
        Some(Self {
            code: code.to_ascii_lowercase(),
            region: region.map(str::to_ascii_uppercase),
        })
    }
}

impl From<Mapping> for FrontMatter {
    fn from(fields: Mapping) -> Self {
        let mut out = Self::default();
        for (name, value) in fields {
            let Some(name) = text(&name) else { continue };
            if value.is_null() {
                continue;
            }
            let valid = match name.as_str() {
                "title" => set(&mut out.title, text(&value)),
                "subtitle" => set(&mut out.subtitle, text(&value)),
                "author" => set(&mut out.author, names(&value)),
                "date" => set(&mut out.date, text(&value)),
                "lang" => set(
                    &mut out.lang,
                    text(&value).and_then(|tag| Language::parse(&tag)),
                ),
                "theme" => set(&mut out.theme, text(&value)),
                "paper" => {
                    let paper = text(&value);
                    set(
                        &mut out.paper,
                        paper.and_then(|name| PaperSize::from_str_case_insensitive(&name).ok()),
                    )
                }
                "toc" => set(&mut out.toc, switch(&value)),
                // Pandoc writes it with a hyphen, and most others with a line.
                "toc_depth" | "toc-depth" => set(&mut out.toc_depth, depth(&value)),
                _ => {
                    out.unknown.push(name);
                    continue;
                }
            };
            if !valid {
                out.invalid.push(name);
            }
        }
        out
    }
}

/// Returns whether there was a value.
fn set<T>(field: &mut Option<T>, value: Option<T>) -> bool {
    *field = value;
    field.is_some()
}

/// Anything that fits on a line, so that `title: 2024` is a title.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(yes) => Some(yes.to_string()),
        _ => None,
    }
}

/// One name, a list of them, or the name in a list of details.
fn names(value: &Value) -> Option<String> {
    match value {
        Value::Sequence(all) => {
            let all: Vec<String> = all.iter().filter_map(names).collect();
            (!all.is_empty()).then(|| all.join(", "))
        }
        Value::Mapping(details) => names(details.get("name")?),
        value => text(value),
    }
}

fn switch(value: &Value) -> Option<bool> {
    match text(value)?.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Some(true),
        "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn depth(value: &Value) -> Option<u8> {
    text(value)?.parse().ok().filter(|depth| *depth > 0)
}

/// The parts of a document that starts with front matter.
struct Sections<'a> {
    yaml: &'a str,
    body: &'a str,
    fields: Result<Mapping, serde_yaml_ng::Error>,
}

/// Take front matter off a document. Lines of dashes are also how to draw a
/// horizontal rule, so what's between them has to look like front matter.
fn split(input: &str) -> Option<Sections<'_>> {
    // Windows programs like to put an invisible mark in front.
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let rest = input.trim_start().strip_prefix("---")?;
    let (dashes, rest) = rest.split_once('\n')?;
    let first = rest.lines().next()?;
    if !dashes.trim().is_empty() || first.trim().is_empty() {
        return None;
    }
    let mut end = 0;
    let line = rest.split_inclusive('\n').find(|line| {
        // YAML also ends at three dots, and Pandoc writes them.
        let is_end = matches!(line.trim_end(), "---" | "...");
        if !is_end {
            end += line.len();
        }
        is_end
    })?;
    let yaml = &rest[..end];
    let fields = match serde_yaml_ng::from_str::<Value>(yaml) {
        Ok(Value::Mapping(fields)) => Ok(fields),
        Ok(Value::Null) if yaml.trim().is_empty() => Ok(Mapping::new()),
        // What YAML takes for a comment is a title between two rules.
        Ok(_) => return None,
        Err(error) => {
            let (name, _) = first.split_once(':')?;
            let is_name = |ch: char| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '"' | '\'');
            if name.is_empty() || !name.trim_end().chars().all(is_name) {
                return None;
            }
            Err(error)
        }
    };
    Some(Sections {
        yaml,
        body: &rest[end + line.len()..],
        fields,
    })
}

/// Whether a document starts with front matter rather than a horizontal rule.
pub fn is_present(input: &str) -> bool {
    split(input).is_some()
}

/// Extract front matter from input, returning (`front_matter`, `body_without_front_matter`).
///
/// Broken YAML is a [`SilkprintError::FrontMatter`] that points at the mistake.
pub fn extract(input: &str) -> Result<(Option<FrontMatter>, String), SilkprintError> {
    let Some(Sections { yaml, body, fields }) = split(input) else {
        return Ok((None, input.to_string()));
    };
    let fields = fields.map_err(|error| SilkprintError::FrontMatter {
        src: miette::NamedSource::new("front matter", printable_source(yaml)),
        span: yaml_error_span(&error, yaml.len()),
    })?;
    Ok((Some(fields.into()), body.to_string()))
}

/// The same for reading: broken front matter is no reason not to show the rest.
pub fn extract_leniently(
    input: &str,
    warnings: &mut WarningCollector,
) -> (Option<FrontMatter>, String) {
    match split(input) {
        None => (None, input.to_string()),
        Some(Sections { body, fields, .. }) => {
            if fields.is_err() {
                warnings.push(SilkprintWarning::BrokenFrontMatter);
            }
            (fields.ok().map(FrontMatter::from), body.to_string())
        }
    }
}

/// Attempt to extract a source span from a `serde_yaml_ng` error.
///
/// If the error includes location info, we construct a span pointing there.
/// Otherwise we fall back to spanning the entire YAML block.
fn yaml_error_span(err: &serde_yaml_ng::Error, yaml_len: usize) -> miette::SourceSpan {
    err.location()
        .map_or_else(|| (0, yaml_len).into(), |loc| (loc.index(), 1).into())
}

/// Warn about the fields that have no effect.
pub fn warn_unused_fields(front_matter: &FrontMatter, warnings: &mut WarningCollector) {
    for field in &front_matter.unknown {
        warnings.push(SilkprintWarning::UnrecognizedFrontMatter {
            field: field.clone(),
        });
    }
    for field in &front_matter.invalid {
        warnings.push(SilkprintWarning::InvalidFrontMatter {
            field: field.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_no_front_matter() {
        let input = "# Hello World\n\nSome body text.";
        let (fm, body) = extract(input).expect("should not error");
        assert!(fm.is_none());
        assert_eq!(body, input);
    }

    #[test]
    fn extract_basic_front_matter() {
        let input = "---\ntitle: My Doc\nauthor: Nova\n---\n# Heading\n";
        let (fm, body) = extract(input).expect("should not error");
        let fm = fm.expect("should have front matter");
        assert_eq!(fm.title.as_deref(), Some("My Doc"));
        assert_eq!(fm.author.as_deref(), Some("Nova"));
        assert_eq!(body, "# Heading\n");
    }

    #[test]
    fn extract_windows_line_endings() {
        let input = "---\r\ntitle: Windows\r\n---\r\nBody text\r\n";
        let (fm, body) = extract(input).expect("should not error");
        let fm = fm.expect("should have front matter");
        assert_eq!(fm.title.as_deref(), Some("Windows"));
        assert_eq!(body, "Body text\r\n");
    }

    #[test]
    fn extract_unknown_fields_captured() {
        let input = "---\ntitle: Test\ncustom_field: hello\n---\nBody\n";
        let (fm, _body) = extract(input).expect("should not error");
        let fm = fm.expect("should have front matter");
        assert_eq!(fm.unknown, ["custom_field"]);
    }

    #[test]
    fn extract_no_closing_delimiter() {
        let input = "---\ntitle: Oops\nno closing\n";
        let (fm, body) = extract(input).expect("should not error");
        assert!(fm.is_none());
        assert_eq!(body, input);
    }

    #[test]
    fn fields_take_what_people_write() {
        let read = |yaml: &str| {
            let (fm, body) = extract(&format!("---\n{yaml}\n---\nBody\n")).expect("valid");
            assert_eq!(body, "Body\n");
            fm.expect("front matter")
        };
        assert_eq!(read("title: 2024").title.as_deref(), Some("2024"));
        assert_eq!(read("date: 2026-02-07").date.as_deref(), Some("2026-02-07"));
        assert_eq!(read("date: \"May 2026\"").date.as_deref(), Some("May 2026"));
        for authors in [
            "author: Ada, Bo",
            "author: [Ada, Bo]",
            "author:\n  - name: Ada\n    email: a@example.com\n  - name: Bo",
        ] {
            assert_eq!(read(authors).author.as_deref(), Some("Ada, Bo"));
        }
        for (toc, expected) in [("true", true), ("\"yes\"", true), ("off", false)] {
            assert_eq!(read(&format!("toc: {toc}")).toc, Some(expected));
        }
        let language = |tag: &str| {
            let language = read(&format!("lang: {tag}")).lang?;
            Some((language.code, language.region))
        };
        assert_eq!(language("de"), Some(("de".into(), None)));
        assert_eq!(language("en-US"), Some(("en".into(), Some("US".into()))));
        assert_eq!(language("zh-Hant"), Some(("zh".into(), Some("TW".into()))));
        assert_eq!(
            language("zh-Hant-HK"),
            Some(("zh".into(), Some("HK".into())))
        );
        assert_eq!(
            language("zh_Hant_tw"),
            Some(("zh".into(), Some("TW".into())))
        );
    }

    #[test]
    fn values_that_make_no_sense_are_left_out() {
        let input =
            "---\ntoc: maybe\ntoc-depth: 0\nlang: klingon\ntitle:\n  a: 1\ndate:\nmine: 1\n---\n";
        let (fm, _) = extract(input).expect("valid");
        let fm = fm.expect("front matter");
        assert_eq!(fm.invalid, ["toc", "toc-depth", "lang", "title"]);
        assert_eq!(fm.unknown, ["mine"]);
        assert_eq!((fm.toc, fm.toc_depth, fm.lang), (None, None, None));
    }

    #[test]
    fn front_matter_from_windows_and_pandoc_is_front_matter() {
        for input in [
            "\u{FEFF}---\r\ntitle: T\r\n---\r\nbody\r\n",
            "---\ntitle: T\n...\nbody\n\n---\n\nmore\n",
        ] {
            let (fm, body) = extract(input).expect("should not error");
            assert_eq!(fm.expect("front matter").title.as_deref(), Some("T"));
            assert!(body.starts_with("body"), "{body:?}");
        }
    }

    #[test]
    fn a_horizontal_rule_does_not_start_front_matter() {
        for input in [
            "---\n\nHello there.\n\n---\n\nMore.\n",
            "---\nHello there.\n\n---\n\nMore.\n",
            "---\n- a\n- b\n---\n",
            "----\na: b\n---\n",
        ] {
            let (fm, body) = extract(input).expect("no front matter");
            assert!(fm.is_none(), "{input}");
            assert_eq!(body, input);
        }
    }

    #[test]
    fn broken_front_matter_stops_a_pdf_but_not_a_reader() {
        let input = "---\ntitle: a: b\n---\n# Heading\n";
        assert!(extract(input).is_err());
        let mut warnings = WarningCollector::new();
        let (fm, body) = extract_leniently(input, &mut warnings);
        assert!(fm.is_none());
        assert_eq!(body, "# Heading\n");
        assert_eq!(warnings.into_warnings().len(), 1);
    }

    #[test]
    fn the_depth_of_the_contents_has_two_spellings() {
        for name in ["toc_depth", "toc-depth"] {
            let fields = serde_yaml_ng::from_str::<Mapping>(&format!("{name}: 2")).expect("yaml");
            let fields = FrontMatter::from(fields);
            assert_eq!(fields.toc_depth, Some(2), "{name}");
            assert!(fields.unknown.is_empty(), "{name}");
        }
    }
}
