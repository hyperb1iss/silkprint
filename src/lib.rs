#[cfg(feature = "cli")]
pub mod cli;
pub mod error;
pub mod fonts;
pub mod render;
pub mod theme;
pub mod warnings;

use std::path::{Path, PathBuf};

use error::SilkprintError;
use warnings::WarningCollector;

/// How to find the theme to apply.
#[derive(Debug, Clone)]
pub enum ThemeSource {
    /// A built-in theme by name.
    BuiltIn(String),
    /// A custom theme file path.
    Custom(PathBuf),
    /// Raw TOML string.
    Inline(String),
}

/// Paper size for the output document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PaperSize {
    #[default]
    A4,
    Letter,
    A5,
    Legal,
}

impl PaperSize {
    pub fn from_str_case_insensitive(s: &str) -> Result<Self, SilkprintError> {
        match s.to_lowercase().as_str() {
            "a4" => Ok(Self::A4),
            "letter" => Ok(Self::Letter),
            "a5" => Ok(Self::A5),
            "legal" => Ok(Self::Legal),
            _ => Err(SilkprintError::InvalidPaperSize {
                size: error::printable(s),
            }),
        }
    }

    pub fn as_typst_str(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::Letter => "us-letter",
            Self::A5 => "a5",
            Self::Legal => "us-legal",
        }
    }
}

/// Options for the render pipeline.
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub theme: ThemeSource,
    /// Whether the theme was explicitly set by the user (vs. default).
    /// When `false`, front matter `theme:` can override.
    pub theme_explicit: bool,
    /// The front matter decides without one, and then it's A4.
    pub paper: Option<PaperSize>,
    pub font_dirs: Vec<PathBuf>,
    pub toc: Option<bool>,
    pub title_page: Option<bool>,
    /// In-memory images the body refers to as `asset:<key>`.
    pub assets: render::assets::Assets,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            theme: ThemeSource::BuiltIn("silkcircuit-dawn".to_string()),
            theme_explicit: false,
            paper: None,
            font_dirs: Vec::new(),
            toc: None,
            title_page: None,
            assets: render::assets::Assets::default(),
        }
    }
}

/// A rendered PDF.
#[derive(Debug, Clone)]
pub struct PdfOutput {
    pub bytes: Vec<u8>,
    pub page_count: usize,
}

/// Render markdown to a PDF.
pub fn render(
    input: &str,
    input_path: Option<&Path>,
    options: &RenderOptions,
) -> Result<(PdfOutput, Vec<warnings::SilkprintWarning>), SilkprintError> {
    let mut warnings = WarningCollector::new();

    // Extract front matter first — it may override the theme
    let (front_matter, body) = render::frontmatter::extract(input)?;
    if let Some(fm) = &front_matter {
        render::frontmatter::warn_unused_fields(fm, &mut warnings);
    }
    let origin = input_path.map(render::origin::DocumentOrigin::local);
    let (resolved_theme, _) = load_effective_theme(
        options,
        front_matter.as_ref(),
        origin.as_ref(),
        &mut warnings,
    )?;

    let pdf = render::render_pipeline(
        &body,
        front_matter.as_ref(),
        input_path,
        options,
        &resolved_theme,
        &mut warnings,
    )?;
    Ok((pdf, warnings.into_warnings()))
}

/// Render markdown to a styled terminal string (one-shot ANSI).
///
/// Sibling to [`render`] / [`render_to_typst`]; shares the upstream front
/// matter + theme resolution so terminal content tracks the PDF's theme.
#[cfg(feature = "terminal")]
pub fn render_to_terminal(
    input: &str,
    input_path: Option<&Path>,
    options: &RenderOptions,
    terminal_options: &render::terminal::TerminalRenderOptions,
) -> Result<(String, Vec<warnings::SilkprintWarning>), SilkprintError> {
    // One-shot output stays text-only for images; the TUI resolves assets from
    // its base_dir and draws graphical bands.
    let origin = input_path.map(render::origin::DocumentOrigin::local);
    render_to_terminal_with_origin(input, origin.as_ref(), options, terminal_options)
}

/// Render markdown to a styled terminal string with a document origin.
#[cfg(feature = "terminal")]
pub fn render_to_terminal_with_origin(
    input: &str,
    origin: Option<&render::origin::DocumentOrigin>,
    options: &RenderOptions,
    terminal_options: &render::terminal::TerminalRenderOptions,
) -> Result<(String, Vec<warnings::SilkprintWarning>), SilkprintError> {
    let mut warnings = WarningCollector::new();

    let (front_matter, body) = render::frontmatter::extract_leniently(input, &mut warnings);
    let (resolved_theme, _) =
        load_effective_theme(options, front_matter.as_ref(), origin, &mut warnings)?;

    let output = render::terminal::render_to_string_with_origin(
        &body,
        &resolved_theme,
        terminal_options,
        &mut warnings,
        origin,
    )?;
    Ok((output, warnings.into_warnings()))
}

/// Resolve the effective theme for terminal rendering, honoring the same
/// precedence as [`render_to_terminal`] (CLI explicit > front matter > default)
/// and returning a display name for the TUI's chrome and theme picker.
#[cfg(feature = "terminal")]
pub fn resolve_terminal_theme(
    input: &str,
    origin: Option<&render::origin::DocumentOrigin>,
    options: &RenderOptions,
) -> Result<
    (
        theme::ResolvedTheme,
        String,
        Vec<warnings::SilkprintWarning>,
    ),
    SilkprintError,
> {
    let mut warnings = WarningCollector::new();
    let (front_matter, _body) = render::frontmatter::extract_leniently(input, &mut warnings);
    let (resolved, source) =
        load_effective_theme(options, front_matter.as_ref(), origin, &mut warnings)?;
    let name = match &source {
        ThemeSource::BuiltIn(n) => n.clone(),
        _ => resolved.tokens.meta.name.clone(),
    };
    Ok((resolved, name, warnings.into_warnings()))
}

#[cfg(feature = "terminal")]
pub use render::terminal::TerminalRenderOptions;
#[cfg(feature = "terminal")]
pub use render::terminal::caps::{ColorChoice, GlyphTier};
#[cfg(feature = "terminal")]
pub use render::terminal::tui::{TerminalTuiOptions, run as run_terminal_tui};

/// Render markdown to Typst source (intermediate representation).
pub fn render_to_typst(
    input: &str,
    options: &RenderOptions,
) -> Result<(String, Vec<warnings::SilkprintWarning>), SilkprintError> {
    render_to_typst_with_path(input, None, options)
}

/// Render markdown to Typst source with an optional input path for asset resolution.
pub fn render_to_typst_with_path(
    input: &str,
    input_path: Option<&Path>,
    options: &RenderOptions,
) -> Result<(String, Vec<warnings::SilkprintWarning>), SilkprintError> {
    let mut warnings = WarningCollector::new();

    let (front_matter, body) = render::frontmatter::extract(input)?;
    if let Some(fm) = &front_matter {
        render::frontmatter::warn_unused_fields(fm, &mut warnings);
    }
    let origin = input_path.map(render::origin::DocumentOrigin::local);
    let (resolved_theme, _) = load_effective_theme(
        options,
        front_matter.as_ref(),
        origin.as_ref(),
        &mut warnings,
    )?;

    let typst_source = render::render_to_typst_source(
        &body,
        front_matter.as_ref(),
        input_path,
        options,
        &resolved_theme,
        &mut warnings,
    )?;
    Ok((typst_source, warnings.into_warnings()))
}

pub fn render_to_html_with_path(
    input: &str,
    input_path: Option<&Path>,
    validate_links: bool,
) -> Result<(String, Vec<warnings::SilkprintWarning>), SilkprintError> {
    let mut warnings = WarningCollector::new();

    let (front_matter, body) = render::frontmatter::extract(input)?;
    if let Some(fm) = &front_matter {
        render::frontmatter::warn_unused_fields(fm, &mut warnings);
    }
    let html = render::render_to_html_source(&body, input_path, validate_links, &mut warnings)?;
    Ok((html, warnings.into_warnings()))
}

/// Load the theme to use: the one asked for, else the document's, else the
/// default. Also returns where it came from.
///
/// Slides and websites have themes of their own in the same field, so a
/// document is shown without its theme rather than not at all.
fn load_effective_theme(
    options: &RenderOptions,
    front_matter: Option<&render::frontmatter::FrontMatter>,
    origin: Option<&render::origin::DocumentOrigin>,
    warnings: &mut WarningCollector,
) -> Result<(theme::ResolvedTheme, ThemeSource), SilkprintError> {
    let named = front_matter
        .and_then(|fm| fm.theme.as_deref())
        .filter(|_| !options.theme_explicit);
    if let Some(name) = named {
        let loaded = document_theme(name, origin).and_then(|source| {
            let mut load = || {
                let theme = theme::load_theme(&source, warnings)?;
                if matches!(source, ThemeSource::Custom(_)) {
                    render::try_theme(&theme, options)?;
                }
                Ok(theme)
            };
            let theme = load().map_err(|error| match error {
                SilkprintError::ThemeNotFound { .. } => {
                    "there is none by that name, see --list-themes".to_string()
                }
                SilkprintError::ThemeInvalid { message, .. } => message,
                SilkprintError::TypstCompilation { diagnostics } => diagnostics.join(", "),
                error => error.to_string(),
            })?;
            Ok((theme, source))
        });
        match loaded {
            Ok(loaded) => return Ok(loaded),
            Err(message) => warnings.push(warnings::SilkprintWarning::ThemeUnavailable {
                name: name.to_string(),
                message,
            }),
        }
    }
    let theme = theme::load_theme(&options.theme, warnings)?;
    Ok((theme, options.theme.clone()))
}

/// The theme a document names. Like its pictures, a file has to be in the
/// document's project, and is looked for from where the document is.
fn document_theme(
    name: &str,
    origin: Option<&render::origin::DocumentOrigin>,
) -> Result<ThemeSource, String> {
    let path = Path::new(name);
    if path.extension().is_none_or(|ext| ext != "toml") {
        return Ok(ThemeSource::BuiltIn(name.to_string()));
    }
    let folder = match origin {
        Some(origin) => origin
            .local_base_dir()
            .ok_or("a document from the web can't use files")?,
        None => PathBuf::new(),
    };
    let path = render::paths::resolve_in_project(path, &folder)?;
    Ok(ThemeSource::Custom(path))
}

#[cfg(test)]
mod tests {
    use super::render_to_html_with_path;

    #[test]
    fn renders_markdown_to_html() {
        let (html, warnings) =
            render_to_html_with_path("# Title\n\nBody", None, false).expect("html");

        assert!(warnings.is_empty());
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<p>Body</p>"));
    }
}
