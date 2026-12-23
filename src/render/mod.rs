pub mod csv;
pub mod emoji;
pub mod escape;
pub mod frontmatter;
pub mod html;
pub mod image;
pub mod input;
pub mod linkcheck;
pub mod markdown;
pub mod mermaid;
pub mod origin;
pub mod preamble;
pub mod remote;
mod semantics;
#[cfg(feature = "terminal")]
pub mod terminal;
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
    let root_dir = input_path.and_then(Path::parent);
    let prepared_images =
        image::PreparedImages::prepare(root, image::ImageMode::Compile, root_dir, warnings);
    markdown::check_content(root, warnings);

    // 2. Generate Typst preamble from theme + front matter + options
    let preamble = preamble::generate(theme, front_matter, options);

    // 3. Emit Typst content from AST (mermaid blocks become image refs)
    let (content, mermaid_sources) = markdown::emit_typst(root, theme, &prepared_images, warnings);

    // 3b. Render mermaid diagrams to SVGs (native Rust — always available)
    let mermaid_svgs = if mermaid_sources.is_empty() {
        std::collections::HashMap::new()
    } else {
        tracing::info!(count = mermaid_sources.len(), "rendering mermaid diagrams");
        mermaid::render_all(&mermaid_sources, theme, warnings)
    };

    // 4. Combine preamble + content
    let typst_source = format!("{preamble}\n\n{content}");

    // 5. Compile to PDF
    let root_dir = input_path
        .and_then(Path::parent)
        .unwrap_or_else(|| Path::new("."));

    typst::compile_to_pdf(
        &typst_source,
        theme,
        root_dir,
        &options.font_dirs,
        &mermaid_svgs,
        prepared_images.remote_assets(),
        warnings,
    )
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
    let prepared_images = image::PreparedImages::prepare(
        root,
        image::ImageMode::TypstOnly,
        input_path.and_then(Path::parent),
        warnings,
    );
    markdown::check_content(root, warnings);

    let preamble = preamble::generate(theme, front_matter, options);
    let (content, _mermaid_sources) = markdown::emit_typst(root, theme, &prepared_images, warnings);
    Ok(format!("{preamble}\n\n{content}"))
}

pub fn render_to_html_source(
    body: &str,
    input_path: Option<&Path>,
    validate_links: bool,
    warnings: &mut WarningCollector,
) -> Result<String, SilkprintError> {
    let arena = comrak::Arena::new();
    let root = markdown::parse(&arena, body);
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
