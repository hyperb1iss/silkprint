use std::fmt;

/// Non-fatal warnings collected during rendering.
///
/// Displayed after completion in default/verbose modes.
/// Suppressed by `--quiet`. Never cause non-zero exit codes.
#[derive(Debug, Clone)]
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
}

impl WarningCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, warning: SilkprintWarning) {
        self.warnings.push(warning);
    }

    /// Say that nested content was flattened, once for the whole document.
    pub(crate) fn nested_too_deeply(&mut self) {
        let known =
            |warning: &SilkprintWarning| matches!(warning, SilkprintWarning::NestedTooDeeply);
        if !self.warnings.iter().any(known) {
            self.warnings.push(SilkprintWarning::NestedTooDeeply);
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
