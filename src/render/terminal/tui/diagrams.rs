//! Rasterize mermaid diagrams for the TUI.
//!
//! Reuses the PDF pipeline's native mermaid → SVG renderer, then rasterizes the
//! SVG with resvg (already in the tree via typst) onto an opaque page-colored
//! background so the result is a flat RGBA image ready for ratatui-image.

use std::io::Read as _;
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
pub(super) static FONTDB: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fontdb = usvg::fontdb::Database::new();
    for font in crate::fonts::load_bundled_fonts() {
        fontdb.load_font_data(font);
    }
    // What SVGs get when they ask for a font we don't have. Without these,
    // usvg looks for Times New Roman and drops the text when it's missing.
    fontdb.set_serif_family("Source Serif 4");
    fontdb.set_sans_serif_family("Inter");
    fontdb.set_monospace_family("JetBrains Mono");
    Arc::new(fontdb)
});

/// Largest drawing to parse. It takes some ten times as much memory.
const MAX_SVG: usize = 16 * 1024 * 1024;

/// Reject oversized mermaid input and cap the rasterized output dimensions so
/// untrusted documents can't drive unbounded render/allocation work.
const MAX_MERMAID_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy)]
pub(super) struct RasterLimits {
    pub(super) scale: f32,
    pub(super) max_dim: f32,
}

pub(super) const SVG_LIMITS: RasterLimits = RasterLimits {
    scale: 1.0,
    max_dim: 4000.0,
};

/// Render a mermaid source to a rasterized image, or say what's wrong with it.
pub(super) fn mermaid_image(
    source: &str,
    theme: &ResolvedTheme,
    bg: Rgb,
    cell: (u32, u32),
) -> Result<DynamicImage, String> {
    if source.len() > MAX_MERMAID_BYTES {
        return Err("it is too large".to_string());
    }
    let svg = crate::render::mermaid::render_one(source, theme)?;
    // Labels come out the size of the terminal's text.
    let limits = RasterLimits {
        scale: text_px(cell) / crate::render::mermaid::LABEL_PX,
        ..SVG_LIMITS
    };
    raster_svg(&svg, bg, limits).ok_or_else(|| "its drawing is not valid".to_string())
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
        // By default an image in a drawing may name any file on the computer.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            ..usvg::ImageHrefResolver::default()
        },
        ..usvg::Options::default()
    };

    let mut unpacked = Vec::new();
    let svg = if svg.starts_with(&[0x1f, 0x8b]) {
        // A few kilobytes can unpack to gigabytes.
        let limit = u64::try_from(MAX_SVG).ok()? + 1;
        let mut packed = flate2::read::MultiGzDecoder::new(svg).take(limit);
        packed.read_to_end(&mut unpacked).ok()?;
        unpacked.as_slice()
    } else {
        svg
    };
    if svg.len() > MAX_SVG {
        return None;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::terminal::style::parse_hex;

    /// Whether anything in `image` is drawn in `ink`.
    fn shows(image: &DynamicImage, ink: Rgb) -> bool {
        image.to_rgb8().pixels().any(|p| {
            p.0.iter()
                .zip([ink.0, ink.1, ink.2])
                .all(|(a, b)| a.abs_diff(b) < 24)
        })
    }

    #[test]
    fn mermaid_labels_show_in_every_theme() {
        for info in crate::theme::builtin::list_themes() {
            let theme = super::super::load_theme_or_default(info.name);
            let bg = parse_hex(&theme.tokens.page.background).expect("page color");
            let ink = parse_hex(&theme.tokens.text.color).expect("text color");
            let source = "flowchart LR\n  A[HMMMH] --> B[HMMMH]\n";
            let image = mermaid_image(source, &theme, bg, (10, 20)).expect("diagram");
            assert!(shows(&image, ink), "{} has no labels", info.name);
        }
    }

    #[test]
    fn svg_cannot_show_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let secret = dir.path().join("secret.png");
        let ink = Rgb(200, 40, 90);
        RgbaImage::from_pixel(50, 50, image::Rgba([ink.0, ink.1, ink.2, 255]))
            .save(&secret)
            .expect("save");
        let png = std::fs::read(&secret).expect("read");
        let draw = |href: &str| {
            let svg = format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'>\
                 <image width='50' height='50' href='{href}'/></svg>"
            );
            raster_svg(svg.as_bytes(), Rgb(255, 255, 255), SVG_LIMITS).expect("svg")
        };
        let path = secret.display().to_string();
        assert!(!shows(&draw(&path), ink));
        assert!(!shows(&draw(&format!("file://{path}")), ink));
        // Pictures inside the drawing are part of it.
        let data = url::form_urlencoded::byte_serialize(&png).collect::<String>();
        assert!(shows(&draw(&format!("data:image/png,{data}")), ink));
    }

    #[test]
    fn packed_svg_is_unpacked_only_so_far() {
        use std::io::Write as _;

        let draw = |padding: usize| {
            let svg = format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><!--{}--></svg>",
                " ".repeat(padding)
            );
            let level = flate2::Compression::fast();
            let mut packed = flate2::write::GzEncoder::new(Vec::new(), level);
            packed.write_all(svg.as_bytes()).expect("pack");
            let packed = packed.finish().expect("pack");
            assert!(packed.len() < MAX_SVG / 100);
            raster_svg(&packed, Rgb(255, 255, 255), SVG_LIMITS)
        };
        assert!(draw(10).is_some());
        assert!(draw(MAX_SVG).is_none());
    }

    #[test]
    fn svg_text_survives_an_unknown_font() {
        for family in ["No Such Font", "Verdana, sans-serif", "ui-monospace"] {
            let svg = format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='80' height='30'>\
                 <text x='5' y='20' font-family='{family}' fill='#000'>HMMMH</text></svg>"
            );
            let image = raster_svg(svg.as_bytes(), Rgb(255, 255, 255), SVG_LIMITS).expect("svg");
            assert!(shows(&image, Rgb(0, 0, 0)), "{family}");
        }
    }
}
