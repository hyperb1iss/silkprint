//! Native mermaid diagram rendering via `mermaid-rs-renderer`.
//!
//! Typst emission renders each `mermaid` code block to SVG as it reaches it,
//! and `World::file()` serves the SVGs as virtual files. A diagram that does
//! not parse keeps its source, shown as an ordinary code block.

use std::collections::HashMap;

#[cfg(target_arch = "wasm32")]
use mermaid_wasm as mermaid_rs_renderer;

use mermaid_rs_renderer::{Graph, compute_layout, parse_mermaid, render_svg};

use crate::theme::ResolvedTheme;
use crate::theme::contrast::{contrast_ratio, distinct, mix};
use crate::warnings::{SilkprintWarning, WarningCollector};

use super::panics::contain;
use super::typst::{Fonts, check_snippet};

use flowchart::Flowchart;

mod flowchart;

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
    /// Returns `None`, with a warning, when the source is not valid Mermaid or
    /// Typst can't draw what it says.
    pub fn render(
        &mut self,
        source: &str,
        fonts: &Fonts,
        warnings: &mut WarningCollector,
    ) -> Option<String> {
        self.seen += 1;
        let vpath = format!("{MERMAID_VPATH_PREFIX}{}.svg", self.seen);
        let drawn = render(source, &self.options).and_then(|svg| {
            let markup = format!("#image(\"{vpath}\")");
            check_snippet(&markup, fonts, Some((&vpath, &svg)))?;
            Ok(svg)
        });
        match drawn {
            Ok(svg) => {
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
    contain(|| draw(source, options))
        .unwrap_or_else(|| Err("the diagram renderer gave up on it".to_string()))
}

fn draw(source: &str, options: &mermaid_rs_renderer::RenderOptions) -> Result<Vec<u8>, String> {
    let layout = compute_layout(&parse(source)?, &options.theme, &options.layout);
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

fn parse(source: &str) -> Result<Graph, String> {
    let read = |source: &str| parse_mermaid(source).map_err(|err| err.to_string());
    let Some(chart) = Flowchart::read(source) else {
        return Ok(read(source)?.graph);
    };
    let mut graph = read(&chart.source)?.graph;
    if graph.nodes.is_empty() && graph.subgraphs.is_empty() {
        return Err("there is nothing in this flowchart that can be drawn".to_string());
    }
    chart.restore(&mut graph);
    Ok(graph)
}

/// Dress a diagram in the document's theme.
///
/// Shapes get an accent outline over a tint of the same color, notes and
/// activations the second accent, and everything structural a step between
/// page and text. Code block colors would be the obvious source, but those
/// are meant to recede, and a diagram drawn with them all but disappears.
fn build_render_options(theme: &ResolvedTheme) -> mermaid_rs_renderer::RenderOptions {
    let t = &theme.tokens;
    let or = |value: &str, default: &str| {
        let value = if value.is_empty() { default } else { value };
        value.to_string()
    };
    let page = or(&t.page.background, "#ffffff");
    let text = or(&t.text.color, "#1a1a2e");
    let mut accents: Vec<&String> = Vec::new();
    for color in [
        &t.links.color,
        &t.headings.color,
        &t.alerts.tip_color,
        &t.alerts.warning_color,
        &t.alerts.important_color,
        &t.alerts.caution_color,
        &t.alerts.note_color,
        &text,
    ] {
        let visible = contrast_ratio(color, &page).is_some_and(|ratio| ratio >= 3.0);
        if visible && accents.iter().all(|taken| distinct(taken, color)) {
            accents.push(color);
        }
    }
    let count = accents.len().max(1);
    let accent = |i: usize| accents.get(i % count).copied().unwrap_or(&text);
    let tint = |color: &str, amount: f64| mix(&page, color, amount);
    // A tint that text goes on, backed off until the text reads. Some themes
    // set body text too softly to reach AA even on the bare page.
    let legible = 4.5_f64.min(contrast_ratio(&text, &page).unwrap_or(4.5) * 0.8);
    let fill = |color: &str, amount: f64| {
        (0..10)
            .map(|step| tint(color, amount * 0.85_f64.powi(step)))
            .find(|fill| contrast_ratio(&text, fill).is_some_and(|ratio| ratio >= legible))
            .unwrap_or_else(|| page.clone())
    };
    let (first, second) = (accent(0).clone(), accent(1).clone());

    let mut opts = mermaid_rs_renderer::RenderOptions::modern();
    let m = &mut opts.theme;

    // Labels are short and small, which suits the heading face better than a
    // text serif. The name needs quotes: CSS doesn't allow a bare word to
    // start with a digit, so an unquoted "Source Serif 4" is no font at all.
    m.font_family = if t.fonts.heading.is_empty() {
        "Inter, sans-serif".to_string()
    } else {
        format!("'{}', sans-serif", t.fonts.heading.replace(['\'', '"'], ""))
    };
    m.font_size = LABEL_PX;

    m.background.clone_from(&page);
    m.text_color.clone_from(&text);
    m.primary_text_color.clone_from(&text);
    m.primary_color = fill(&first, 0.1);
    m.primary_border_color.clone_from(&first);
    m.secondary_color = fill(&second, 0.12);
    m.tertiary_color = tint(&text, 0.05);
    m.line_color = tint(&text, 0.65);
    m.edge_label_background.clone_from(&page);
    m.cluster_background = tint(&text, 0.035);
    m.cluster_border = tint(&text, 0.25);

    m.sequence_actor_fill = fill(&first, 0.1);
    m.sequence_actor_border.clone_from(&first);
    m.sequence_actor_line = tint(&text, 0.25);
    m.sequence_note_fill = fill(&second, 0.12);
    m.sequence_note_border.clone_from(&second);
    m.sequence_activation_fill = tint(&second, 0.3);
    m.sequence_activation_border.clone_from(&second);

    m.git_colors = std::array::from_fn(|i| accent(i).clone());
    m.git_inv_colors = std::array::from_fn(|_| page.clone());
    m.git_branch_label_colors = std::array::from_fn(|_| page.clone());
    m.git_commit_label_color.clone_from(&text);
    m.git_commit_label_background = tint(&text, 0.08);
    m.git_tag_label_color.clone_from(&text);
    m.git_tag_label_background = fill(&second, 0.12);
    m.git_tag_label_border.clone_from(&second);

    // Paler each time around, so slices differ even in a one-color theme.
    let strength = |i: usize| [0.4, 0.22, 0.1][(i / count).min(2)];
    m.pie_colors = std::array::from_fn(|i| fill(accent(i), strength(i)));
    m.pie_opacity = 1.0;
    m.pie_title_text_color.clone_from(&text);
    m.pie_title_text_size = LABEL_PX * 1.25;
    m.pie_section_text_color.clone_from(&text);
    m.pie_section_text_size = LABEL_PX;
    m.pie_legend_text_color.clone_from(&text);
    m.pie_legend_text_size = LABEL_PX;
    m.pie_stroke_color.clone_from(&page);
    m.pie_outer_stroke_color.clone_from(&page);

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
    fn diagrams_stand_out_from_the_page_in_every_theme() {
        for info in crate::theme::builtin::list_themes() {
            let source = crate::ThemeSource::BuiltIn(info.name.to_string());
            let theme = crate::theme::load_theme(&source, &mut WarningCollector::new());
            let m = build_render_options(&theme.expect("theme")).theme;
            let on_page = |color: &str| contrast_ratio(color, &m.background).expect("hex");
            let outlines = [&m.primary_border_color, &m.sequence_note_border];
            for color in outlines.into_iter().chain([&m.line_color]) {
                let contrast = on_page(color);
                assert!(contrast >= 2.5, "{}: {color} at {contrast:.1}", info.name);
            }
            let legible = 4.5_f64.min(on_page(&m.text_color) * 0.8);
            assert!(m.pie_colors[..3].windows(2).all(|pair| pair[0] != pair[1]));
            for fill in [&m.primary_color, &m.sequence_note_fill]
                .into_iter()
                .chain(&m.pie_colors)
            {
                let contrast = contrast_ratio(&m.text_color, fill).expect("hex");
                assert!(
                    contrast >= legible,
                    "{}: text on {fill} at {contrast:.1}",
                    info.name
                );
            }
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
    fn a_diagram_that_makes_the_renderer_panic_is_an_error() {
        let message = render_source("flowchart LR\n  A --> B\n  C D[/]\n").expect_err("no diagram");
        assert!(message.contains("gave up"), "{message}");
    }

    #[test]
    fn rejects_input_that_is_not_a_diagram() {
        for source in ["", "nonsense\n  foo\n", "flowchart LR\n  A -->\n"] {
            assert!(render_source(source).is_err(), "should fail: {source:?}");
        }
    }
}
