mod anchors;
pub mod assets;
pub mod csv;
#[cfg(feature = "terminal")]
pub mod document;
pub mod emoji;
pub mod escape;
pub mod frontmatter;
pub mod html;
pub mod image;
pub mod latex;
pub mod linkcheck;
pub mod markdown;
mod math;
pub mod mermaid;
pub mod origin;
#[cfg(feature = "pdf-read")]
pub mod pages;
mod panics;
pub(crate) mod paths;
pub mod preamble;
pub mod remote;
mod semantics;
#[cfg(feature = "formats")]
pub mod source;
#[cfg(feature = "terminal")]
pub mod terminal;
mod tripwire;
mod typefaces;
pub mod typst;

use std::path::Path;

use crate::error::SilkprintError;
use crate::theme::ResolvedTheme;
use crate::warnings::WarningCollector;
use crate::{PdfOutput, RenderOptions};

use self::frontmatter::FrontMatter;

/// Orchestrates the full render pipeline: parse → emit → compile → PDF.
///
/// Front matter has already been extracted by the caller (`lib.rs`) so
/// the theme can be resolved with front-matter overrides applied.
pub fn render_pipeline(
    body: &str,
    front_matter: Option<&FrontMatter>,
    input_path: Option<&Path>,
    options: &RenderOptions,
    theme: &ResolvedTheme,
    warnings: &mut WarningCollector,
) -> Result<PdfOutput, SilkprintError> {
    // 1. Parse markdown to AST
    let arena = comrak::Arena::new();
    let root = markdown::parse(&arena, body);

    // 1b. Resolve image assets and run content checks.
    let (theme, fonts) = typefaces::of_theme(theme, &options.font_dirs, warnings);
    let theme = &theme;
    let sources = image::ImageSources {
        mode: image::ImageMode::Compile,
        root_dir: input_path.and_then(Path::parent),
        fonts: &fonts,
        assets: &options.assets,
    };
    let prepared_images = image::PreparedImages::prepare(root, sources, warnings);
    markdown::check_content(root, warnings);

    // 2. Generate Typst preamble from theme + front matter + options
    let preamble = preamble::generate(theme, front_matter, options);

    // 3. Emit Typst content from AST (mermaid blocks become image refs)
    let (content, mermaid_svgs) =
        markdown::emit_typst(root, theme, &prepared_images, &fonts, warnings);

    // 4. Combine preamble + content
    let direction = typefaces::direction(body, front_matter);
    let typst_source = format!("{direction}{preamble}\n\n{content}");
    let fonts = typefaces::of_document(
        &typst_source,
        front_matter,
        &fonts,
        &[&mermaid_svgs, prepared_images.embedded()],
        warnings,
    );

    // 5. Compile to PDF
    typst::compile_to_pdf(
        &typst_source,
        theme,
        &fonts,
        &mermaid_svgs,
        prepared_images.embedded(),
    )
}

/// Try a theme on a page with some of everything, because a theme that can be
/// read may still have a `margin_top = "banana"` in it.
pub(crate) fn try_theme(
    theme: &ResolvedTheme,
    options: &RenderOptions,
) -> Result<(), SilkprintError> {
    const PAGE: &str = "# A `b`\n\n## C\n\n### D\n\n#### E\n\n##### F\n\n###### G\n\n\
        Text *e* **s** ~~d~~ ==h== `code` [link](https://example.com) $x$[^1]\n\n\
        > quote\n\n> [!NOTE]\n> note\n\n- a\n  - b\n\n1. c\n\n- [ ] d\n- [x] e\n\n\
        | a | b |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\n\
        ```rust\nfn main() {}\n```\n\nterm\n\n: meaning\n\n***\n\n[^1]: note\n";
    let options = RenderOptions {
        toc: Some(true),
        title_page: Some(true),
        ..options.clone()
    };
    let mut warnings = WarningCollector::new();
    render_pipeline(PAGE, None, None, &options, theme, &mut warnings).map(|_| ())
}

/// Orchestrates the pipeline up to Typst source generation (no compilation).
pub fn render_to_typst_source(
    body: &str,
    front_matter: Option<&FrontMatter>,
    input_path: Option<&Path>,
    options: &RenderOptions,
    theme: &ResolvedTheme,
    warnings: &mut WarningCollector,
) -> Result<String, SilkprintError> {
    let arena = comrak::Arena::new();
    let root = markdown::parse(&arena, body);
    let (theme, fonts) = typefaces::of_theme(theme, &options.font_dirs, warnings);
    let theme = &theme;
    let sources = image::ImageSources {
        mode: image::ImageMode::TypstOnly,
        root_dir: input_path.and_then(Path::parent),
        fonts: &fonts,
        assets: &options.assets,
    };
    let prepared_images = image::PreparedImages::prepare(root, sources, warnings);
    markdown::check_content(root, warnings);

    let preamble = preamble::generate(theme, front_matter, options);
    let (content, _mermaid_svgs) =
        markdown::emit_typst(root, theme, &prepared_images, &fonts, warnings);
    let direction = typefaces::direction(body, front_matter);
    Ok(format!("{direction}{preamble}\n\n{content}"))
}

pub fn render_to_html_source(
    body: &str,
    input_path: Option<&Path>,
    validate_links: bool,
    warnings: &mut WarningCollector,
) -> Result<String, SilkprintError> {
    let arena = comrak::Arena::new();
    // Web pages typeset LaTeX themselves.
    let root = markdown::parse_as_written(&arena, body);
    markdown::check_content(root, warnings);
    if validate_links {
        linkcheck::validate_links(root, input_path, warnings);
    }
    let mut html = String::new();
    comrak::format_html(root, &markdown::comrak_options(), &mut html).map_err(|err| {
        SilkprintError::RenderFailed {
            details: err.to_string(),
            hint: "failed to export Markdown as HTML".to_string(),
        }
    })?;
    Ok(html)
}
