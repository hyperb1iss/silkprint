//! Rasterize mermaid diagrams for the TUI.
//!
//! Reuses the PDF pipeline's native mermaid → SVG renderer, then rasterizes the
//! SVG with resvg (already in the tree via typst) onto an opaque page-colored
//! background so the result is a flat RGBA image ready for ratatui-image.

use std::sync::{Arc, LazyLock};

use image::{DynamicImage, RgbaImage};
use resvg::tiny_skia;
use resvg::usvg;

use crate::theme::ResolvedTheme;

use super::super::model::Rgb;

/// Bundled-font database for SVG text, built once and shared across diagrams.
/// Parsing the bundled fonts (which include the multi-MB color emoji font)
/// takes ~0.5s, so rebuilding it per diagram made multi-diagram documents
/// stutter on open.
static FONTDB: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fontdb = usvg::fontdb::Database::new();
    for font in crate::fonts::load_bundled_fonts() {
        fontdb.load_font_data(font);
    }
    Arc::new(fontdb)
});

/// Reject oversized mermaid input and cap the rasterized output dimensions so
/// untrusted documents can't drive unbounded render/allocation work.
const MAX_MERMAID_BYTES: usize = 32 * 1024;
/// Mermaid's own label size. Diagrams are scaled so labels match the
/// terminal's text.
const MERMAID_FONT_PX: f32 = 14.0;

#[derive(Clone, Copy)]
pub(super) struct RasterLimits {
    pub(super) scale: f32,
    pub(super) max_dim: f32,
}

pub(super) const SVG_LIMITS: RasterLimits = RasterLimits {
    scale: 1.0,
    max_dim: 4000.0,
};

/// Render a mermaid source to a rasterized image, or `None` on failure.
pub(super) fn mermaid_image(
    source: &str,
    theme: &ResolvedTheme,
    bg: Rgb,
    cell: (u32, u32),
) -> Option<DynamicImage> {
    if source.len() > MAX_MERMAID_BYTES {
        return None;
    }
    let svg = crate::render::mermaid::render_one(source, theme).ok()?;
    let limits = RasterLimits {
        scale: text_px(cell) / MERMAID_FONT_PX,
        ..SVG_LIMITS
    };
    raster_svg(&svg, bg, limits)
}

/// Font size, in pixels, that sits level with the terminal's own text: about
/// two thirds of a cell's height.
pub(super) fn text_px(cell: (u32, u32)) -> f32 {
    f32::from(u16::try_from(cell.1).unwrap_or(20)) * 0.68
}

// SVG sizing is f32 metrics mapped onto integer pixel dimensions.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::as_conversions
)]
pub(super) fn raster_svg(svg: &[u8], bg: Rgb, limits: RasterLimits) -> Option<DynamicImage> {
    let options = usvg::Options {
        fontdb: FONTDB.clone(),
        ..usvg::Options::default()
    };

    let tree = usvg::Tree::from_data(svg, &options).ok()?;
    let size = tree.size();
    let (sw, sh) = (size.width().max(1.0), size.height().max(1.0));
    let largest = (limits.max_dim / sw).min(limits.max_dim / sh);
    let scale = limits.scale.min(largest).max(0.01);
    let width = (sw * scale).ceil().max(1.0) as u32;
    let height = (sh * scale).ceil().max(1.0) as u32;

    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    pixmap.fill(tiny_skia::Color::from_rgba8(bg.0, bg.1, bg.2, 255));
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );

    // Opaque background → premultiplied RGBA equals straight RGBA.
    RgbaImage::from_raw(width, height, pixmap.data().to_vec()).map(DynamicImage::ImageRgba8)
}
