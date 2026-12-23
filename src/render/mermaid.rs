//! Native mermaid diagram rendering via `mermaid-rs-renderer`.
//!
//! Typst emission renders each `mermaid` code block to SVG as it reaches it,
//! and `World::file()` serves the SVGs as virtual files. A diagram that does
//! not parse keeps its source, shown as an ordinary code block.

use std::collections::HashMap;

#[cfg(target_arch = "wasm32")]
use mermaid_wasm as mermaid_rs_renderer;

use mermaid_rs_renderer::{compute_layout, parse_mermaid, render_svg};

use crate::theme::ResolvedTheme;
use crate::warnings::{SilkprintWarning, WarningCollector};

/// Virtual path prefix for mermaid SVGs served through the Typst World.
pub const MERMAID_VPATH_PREFIX: &str = "/__mermaid_";

/// Label size in the diagram's own units.
pub const LABEL_PX: f32 = 13.0;

/// The diagrams of one document, keyed by virtual path once rendered.
pub struct Diagrams {
    options: mermaid_rs_renderer::RenderOptions,
    seen: usize,
    svgs: HashMap<String, Vec<u8>>,
}

impl Diagrams {
    pub fn new(theme: &ResolvedTheme) -> Self {
        Self {
            options: build_render_options(theme),
            seen: 0,
            svgs: HashMap::new(),
        }
    }

    /// Render the next diagram and return its virtual path.
    ///
    /// Returns `None`, with a warning, when the source is not valid Mermaid.
    pub fn render(&mut self, source: &str, warnings: &mut WarningCollector) -> Option<String> {
        self.seen += 1;
        match render(source, &self.options) {
            Ok(svg) => {
                let vpath = format!("{MERMAID_VPATH_PREFIX}{}.svg", self.seen);
                self.svgs.insert(vpath.clone(), svg);
                Some(vpath)
            }
            Err(message) => {
                warnings.push(SilkprintWarning::MermaidRenderFailed {
                    index: self.seen,
                    message,
                });
                None
            }
        }
    }

    pub fn into_svgs(self) -> HashMap<String, Vec<u8>> {
        self.svgs
    }
}

/// Render a single mermaid source to SVG bytes, or say why it is not valid.
///
/// Used by the terminal reader, which rasterizes the SVG rather than serving it
/// through the Typst world.
#[cfg(feature = "terminal")]
pub fn render_one(source: &str, theme: &ResolvedTheme) -> Result<Vec<u8>, String> {
    render(source, &build_render_options(theme))
}

/// `mermaid_rs_renderer::render_with_options` minus its validator, which
/// rejects valid diagrams: `A->>+B` activations and `<<interface>>` lines.
/// The parser itself still reports unusable input.
fn render(source: &str, options: &mermaid_rs_renderer::RenderOptions) -> Result<Vec<u8>, String> {
    let parsed = parse_mermaid(source).map_err(|err| err.to_string())?;
    let layout = compute_layout(&parsed.graph, &options.theme, &options.layout);
    let svg = render_svg(&layout, &options.theme, &options.layout);
    // Put back the quotes around the font name, which the renderer strips.
    let quoted = &options.theme.font_family;
    let bare = quoted.replace('\'', "").replace(", ", ",");
    let svg = svg.replace(
        &format!("font-family=\"{bare}\""),
        &format!("font-family=\"{quoted}\""),
    );
    Ok(svg.into_bytes())
}

/// Build mermaid `RenderOptions` from the `SilkPrint` theme.
///
/// Maps theme colors to mermaid's node fill, stroke, text, and line colors
/// so diagrams match the document's visual identity.
fn build_render_options(theme: &ResolvedTheme) -> mermaid_rs_renderer::RenderOptions {
    let t = &theme.tokens;

    let mut opts = mermaid_rs_renderer::RenderOptions::modern();

    // Map SilkPrint colors → mermaid theme fields
    let bg = if t.page.background.is_empty() {
        "#ffffff"
    } else {
        &t.page.background
    };
    let node_fill = if t.code_block.background.is_empty() {
        "#f4f4f8"
    } else {
        &t.code_block.background
    };
    let border = if t.code_block.border_color.is_empty() {
        "#c8c8d4"
    } else {
        &t.code_block.border_color
    };
    let text_color = if t.text.color.is_empty() {
        "#1a1a2e"
    } else {
        &t.text.color
    };
    let accent = if t.headings.color.is_empty() {
        &t.text.color
    } else {
        &t.headings.color
    };
    let line_color = if t.table.header_border_color.is_empty() {
        border
    } else {
        &t.table.header_border_color
    };

    // Labels are short and small, which suits the heading face better than a
    // text serif. The name needs quotes: CSS doesn't allow a bare word to
    // start with a digit, so an unquoted "Source Serif 4" is no font at all.
    let font = if t.fonts.heading.is_empty() {
        "Inter, sans-serif".to_string()
    } else {
        format!("'{}', sans-serif", t.fonts.heading.replace(['\'', '"'], ""))
    };

    opts.theme.background = bg.to_string();
    opts.theme.primary_color = node_fill.to_string();
    opts.theme.primary_text_color = text_color.to_string();
    opts.theme.primary_border_color = border.to_string();
    opts.theme.line_color = line_color.to_string();
    opts.theme.text_color = text_color.to_string();
    opts.theme.secondary_color = bg.to_string();
    opts.theme.tertiary_color = node_fill.to_string();
    opts.theme.edge_label_background = bg.to_string();
    opts.theme.cluster_background = node_fill.to_string();
    opts.theme.cluster_border = border.to_string();
    opts.theme.font_family = font;
    opts.theme.font_size = LABEL_PX;

    // Sequence diagram colors
    opts.theme.sequence_actor_fill = node_fill.to_string();
    opts.theme.sequence_actor_border = border.to_string();
    opts.theme.sequence_note_fill = node_fill.to_string();
    opts.theme.sequence_note_border = border.to_string();
    opts.theme.sequence_activation_fill = node_fill.to_string();
    opts.theme.sequence_activation_border.clone_from(accent);

    tracing::debug!(
        background = bg,
        node_fill,
        text = text_color,
        accent,
        "built mermaid theme from SilkPrint tokens"
    );

    opts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_source(source: &str) -> Result<Vec<u8>, String> {
        render(source, &mermaid_rs_renderer::RenderOptions::modern())
    }

    #[test]
    fn renders_syntax_the_upstream_validator_rejects() {
        for source in [
            "sequenceDiagram\n  participant A\n  participant B\n  A->>+B: call\n  B-->>-A: done\n",
            "classDiagram\n  Shape <|-- Circle\n  <<interface>> Shape\n",
        ] {
            assert!(render_source(source).is_ok(), "should render: {source}");
        }
    }

    #[test]
    fn labels_keep_a_quoted_font_name() {
        let mut options = mermaid_rs_renderer::RenderOptions::modern();
        options.theme.font_family = "'Source Serif 4', sans-serif".to_string();
        let source = "flowchart LR\n  A[HMMMH] --> B\n";
        let svg = String::from_utf8(render(source, &options).expect("svg")).expect("utf-8");
        assert!(svg.contains(r#"font-family="'Source Serif 4', sans-serif""#));
        assert!(!svg.contains(r#"font-family="Source"#), "{svg}");
    }

    #[test]
    fn rejects_input_that_is_not_a_diagram() {
        for source in ["", "nonsense\n  foo\n", "flowchart LR\n  A -->\n"] {
            assert!(render_source(source).is_err(), "should fail: {source:?}");
        }
    }
}
