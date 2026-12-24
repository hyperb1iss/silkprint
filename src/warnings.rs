use std::collections::{BTreeSet, HashSet};
use std::fmt;

/// Non-fatal warnings collected during rendering.
///
/// Displayed after completion in default/verbose modes.
/// Suppressed by `--quiet`. Never cause non-zero exit codes.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SilkprintWarning {
    ImageNotFound {
        path: String,
    },
    ImageUnreadable {
        path: String,
        message: String,
    },
    FontNotAvailable {
        name: String,
        fallback: String,
    },
    LettersWithoutFont {
        letters: String,
    },
    UnknownLanguage {
        lang: String,
    },
    UnrecognizedFrontMatter {
        field: String,
    },
    InvalidFrontMatter {
        field: String,
    },
    BrokenFrontMatter,
    ThemeUnavailable {
        name: String,
        message: String,
    },
    ContrastRatio {
        element: String,
        ratio: f64,
        minimum: f64,
    },
    RemoteImageSkipped {
        url: String,
    },
    RemoteImageFetchFailed {
        url: String,
        message: String,
    },
    MermaidRenderFailed {
        index: usize,
        message: String,
    },
    MathUnsupported {
        formula: String,
        message: String,
    },
    NestedTooDeeply,
    UnsupportedHtmlTag {
        tag: String,
    },
    FootnoteNotFound {
        name: String,
    },
    LinkValidationFailed {
        target: String,
        message: String,
    },
}

impl SilkprintWarning {
    pub(crate) fn letters_without_font(missing: &BTreeSet<char>) -> Option<Self> {
        const SHOWN: usize = 12;
        let mut letters: Vec<String> = missing.iter().take(SHOWN).map(char::to_string).collect();
        if missing.len() > SHOWN {
            letters.push(format!("and {} more", missing.len() - SHOWN));
        }
        let letters = letters.join(" ");
        (!missing.is_empty()).then_some(Self::LettersWithoutFont { letters })
    }
}

impl fmt::Display for SilkprintWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ImageNotFound { path } => {
                write!(f, "image '{path}' not found, skipping")
            }
            Self::ImageUnreadable { path, message } => {
                write!(f, "image '{path}' can't be used: {message}")
            }
            Self::FontNotAvailable { name, fallback } => {
                write!(
                    f,
                    "font '{name}' not available, falling back to '{fallback}'"
                )
            }
            Self::LettersWithoutFont { letters } => {
                write!(
                    f,
                    "no font has these characters, so they show as boxes: {letters}"
                )
            }
            Self::UnknownLanguage { lang } => {
                write!(
                    f,
                    "code block language '{lang}' not recognized for highlighting"
                )
            }
            Self::UnrecognizedFrontMatter { field } => {
                write!(f, "unrecognized front matter field: '{field}'")
            }
            Self::InvalidFrontMatter { field } => {
                write!(
                    f,
                    "ignoring front matter field with an unusable value: '{field}'"
                )
            }
            Self::BrokenFrontMatter => write!(f, "ignoring front matter that isn't valid YAML"),
            Self::ThemeUnavailable { name, message } => {
                write!(f, "not using the document's theme '{name}': {message}")
            }
            Self::ContrastRatio {
                element,
                ratio,
                minimum,
            } => {
                write!(
                    f,
                    "{element}: contrast ratio {ratio:.2}:1 below minimum {minimum:.1}:1"
                )
            }
            Self::RemoteImageSkipped { url } => {
                write!(
                    f,
                    "remote image skipped for this render mode or target: {url}"
                )
            }
            Self::RemoteImageFetchFailed { url, message } => {
                write!(f, "remote image fetch failed for '{url}': {message}")
            }
            Self::MermaidRenderFailed { index, message } => {
                write!(
                    f,
                    "mermaid diagram {index} is invalid, showing its source: {message}"
                )
            }
            Self::MathUnsupported { formula, message } => {
                write!(f, "formula '{formula}' shown as source: {message}")
            }
            Self::NestedTooDeeply => {
                write!(f, "content nested too deeply, shown as plain text")
            }
            Self::UnsupportedHtmlTag { tag } => {
                write!(f, "unsupported HTML tag <{tag}>, content may be lost")
            }
            Self::FootnoteNotFound { name } => {
                write!(f, "footnote '{name}' referenced but not defined")
            }
            Self::LinkValidationFailed { target, message } => {
                write!(f, "link validation failed for '{target}': {message}")
            }
        }
    }
}

/// Collects warnings during the rendering pipeline.
#[derive(Debug, Default)]
pub struct WarningCollector {
    warnings: Vec<SilkprintWarning>,
    seen: HashSet<String>,
}

impl WarningCollector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Collect a warning, unless it was given before. A document with a hundred
    /// blocks in the same unknown language is told once.
    pub fn push(&mut self, warning: SilkprintWarning) {
        if self.seen.insert(warning.to_string()) {
            self.warnings.push(warning);
        }
    }

    pub fn warnings(&self) -> &[SilkprintWarning] {
        &self.warnings
    }

    pub fn into_warnings(self) -> Vec<SilkprintWarning> {
        self.warnings
    }

    pub fn is_empty(&self) -> bool {
        self.warnings.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_said_twice() {
        let unknown = |lang: &str| SilkprintWarning::UnknownLanguage { lang: lang.into() };
        let mut warnings = WarningCollector::new();
        for lang in ["fish", "fish", "zig", "fish"] {
            warnings.push(unknown(lang));
        }
        let given: Vec<String> = warnings
            .warnings()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            given,
            [unknown("fish"), unknown("zig")].map(|w| w.to_string())
        );
    }
}
