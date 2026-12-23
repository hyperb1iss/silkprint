//! Page rasterization, night recoloring and highlights.

use hayro::hayro_interpret::TransformExt;
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use image::{Rgb, Rgba, RgbaImage};

use super::geometry::cast::{channel, count, index, pixels, round};
use super::geometry::{Rect, page_size};
use super::guard::{MAX_RASTER_AREA, MAX_RASTER_SIDE};
use super::scan::ImageArea;
use super::worker::Engine;

/// How a page should look.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageStyle {
    pub paper: Paper,
    pub highlights: Vec<Highlight>,
}

/// The color scheme of the page itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Paper {
    /// Exactly what the document specifies.
    #[default]
    Original,
    /// White becomes `background`, black becomes `foreground`, and everything
    /// in between keeps its hue. Photographs are left alone.
    Night {
        background: Rgb<u8>,
        foreground: Rgb<u8>,
    },
}

/// A marked area, painted so that the text under it stays readable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Highlight {
    pub rect: Rect,
    /// The alpha channel sets the strength of the tint.
    pub color: Rgba<u8>,
}

impl Highlight {
    /// Paints over a page already drawn at `scale` pixels per point. Takes a
    /// part of a page too, as long as `rect` is relative to that part and the
    /// part holds all of it: the colors are judged by what is under it.
    pub fn paint(&self, image: &mut RgbaImage, scale: f32) {
        tint(image, self, scale);
    }
}

/// The raster size for a page at a requested width, scaled down if the result
/// would be unreasonably large. The aspect ratio is always the page's.
pub(super) fn raster_size(page: (f32, f32), width_px: u32) -> (u32, u32) {
    let aspect = page.1 / page.0;
    let wanted = pixels(width_px.max(1));
    let width = wanted
        .min(MAX_RASTER_SIDE)
        .min(MAX_RASTER_SIDE / aspect)
        .min((MAX_RASTER_AREA / aspect).sqrt());
    (round(width).max(1), round(width * aspect).max(1))
}

/// How wide a page has to be for a `share` of it to be `width_px` wide.
pub(super) fn enlarged(width_px: u32, share: f32) -> u32 {
    round((pixels(width_px) / share).min(MAX_RASTER_SIDE)).max(1)
}

/// The part of a page inside `rect`.
pub(super) fn cut(page: &RgbaImage, rect: &Rect, page_width: f32) -> RgbaImage {
    let scale = pixels(page.width()) / page_width;
    // Whole pixels only: the ones a photo ends in are mixed with the paper.
    let start = |value: f32| round((value * scale).ceil());
    let length = |from: f32, to: f32| round((to * scale).floor()).saturating_sub(start(from));
    let (width, height) = (length(rect.x0, rect.x1), length(rect.y0, rect.y1));
    let (left, top) = (start(rect.x0), start(rect.y0));
    image::imageops::crop_imm(page, left, top, width.max(1), height.max(1)).to_image()
}

/// Draws a page onto white paper.
pub(super) fn draw<'a>(
    engine: &Engine<'a>,
    page: &'a Page<'a>,
    (width, height): (u32, u32),
) -> Option<RgbaImage> {
    let (page_width, page_height) = page_size(page);
    let mut context = RenderContext::new(u16::try_from(width).ok()?, u16::try_from(height).ok()?);
    let transform = Affine::scale_non_uniform(
        f64::from(width) / f64::from(page_width),
        f64::from(height) / f64::from(page_height),
    ) * page.initial_transform(true).to_kurbo();
    hayro::render_into(
        page,
        &engine.render_cache,
        &engine.interpreter,
        &engine.render,
        &mut context,
        transform,
    );
    context.flush();

    let mut pixmap = Pixmap::new(context.width(), context.height());
    context.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..RasterizerSettings::default()
        },
    );
    RgbaImage::from_raw(width, height, pixmap.data_as_u8_slice().to_vec())
}

/// Applies the parts of a style that are not in the document.
pub(super) fn dress(
    image: &mut RgbaImage,
    style: &PageStyle,
    images: &[ImageArea],
    page_width: f32,
) {
    let scale = pixels(image.width()) / page_width;
    if let Paper::Night {
        background,
        foreground,
    } = style.paper
    {
        let photos: Vec<Window> = images
            .iter()
            .map(|area| Window::new(&area.rect, scale, image))
            .filter(|window| is_photo(image, window))
            .collect();
        recolor(image, &Night::new(background, foreground), &photos);
    }
    for highlight in &style.highlights {
        highlight.paint(image, scale);
    }
}

/// A rectangle of whole pixels, clipped to the image.
#[derive(Debug, Clone, Copy)]
struct Window {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Window {
    fn new(rect: &Rect, scale: f32, image: &RgbaImage) -> Self {
        let limit = |value: f32, size: u32| index((value * scale).clamp(0.0, pixels(size)));
        Self {
            x0: limit(rect.x0, image.width()),
            y0: limit(rect.y0, image.height()),
            x1: limit(rect.x1, image.width()),
            y1: limit(rect.y1, image.height()),
        }
    }

    fn area(&self) -> usize {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }
}

/// Tells photographs from scans, diagrams and screenshots of paper. Those are
/// mostly blank and read better recolored along with the page around them.
fn is_photo(image: &RgbaImage, window: &Window) -> bool {
    const SAMPLES: usize = 4_096;
    if window.area() == 0 {
        return false;
    }
    let step = (window.area() / SAMPLES).isqrt().max(1);
    let (mut total, mut blank) = (0_usize, 0_usize);
    for y in (window.y0..window.y1).step_by(step) {
        for x in (window.x0..window.x1).step_by(step) {
            let [r, g, b, _] = pixel(image, x, y);
            total += 1;
            blank += usize::from(r.min(g).min(b) > 225);
        }
    }
    count(blank) < count(total) * 0.45
}

fn pixel(image: &RgbaImage, x: usize, y: usize) -> [u8; 4] {
    let at = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    image
        .get_pixel_checked(at(x), at(y))
        .map_or([255; 4], |pixel| pixel.0)
}

fn recolor(image: &mut RgbaImage, night: &Night, photos: &[Window]) {
    let width = index(pixels(image.width()));
    let mut memo = Memo::new(night);
    for (y, row) in image.chunks_exact_mut(width * 4).enumerate() {
        // Photos on this row, as spans to leave alone.
        let mut spans: Vec<(usize, usize)> = photos
            .iter()
            .filter(|photo| (photo.y0..photo.y1).contains(&y))
            .map(|photo| (photo.x0, photo.x1))
            .collect();
        spans.sort_unstable();
        let mut x = 0;
        for (from, to) in spans.into_iter().chain(std::iter::once((width, width))) {
            if from > x {
                memo.recolor(&mut row[x * 4..from * 4]);
            }
            x = x.max(to);
        }
    }
}

/// Remembers recently mapped colors. Pages use few, and the mapping is dear.
struct Memo<'a> {
    night: &'a Night,
    slots: Vec<([u8; 3], [u8; 3])>,
}

impl<'a> Memo<'a> {
    const SLOTS: usize = 1 << 14;

    fn new(night: &'a Night) -> Self {
        // An empty slot has to hold a true pair, since any color may ask for it.
        let black = night.map([0; 3]);
        Self {
            night,
            slots: vec![([0; 3], black); Self::SLOTS],
        }
    }

    fn recolor(&mut self, row: &mut [u8]) {
        for pixel in row.as_chunks_mut::<4>().0 {
            let color = [pixel[0], pixel[1], pixel[2]];
            let hash = (usize::from(color[0]) * 0x9E5)
                ^ (usize::from(color[1]) * 0x3D1)
                ^ (usize::from(color[2]) * 0x11B);
            let slot = &mut self.slots[hash % Self::SLOTS];
            if slot.0 != color {
                *slot = (color, self.night.map(color));
            }
            pixel[..3].copy_from_slice(&slot.1);
        }
    }
}

/// Maps the page's colors onto a dark scheme.
///
/// Lightness is interpolated between the two target colors and the hue is
/// carried over, in Oklab, so that a red stays red and equally readable.
struct Night {
    background: Lab,
    foreground: Lab,
}

impl Night {
    fn new(background: Rgb<u8>, foreground: Rgb<u8>) -> Self {
        Self {
            background: background.into(),
            foreground: foreground.into(),
        }
    }

    fn map(&self, color: [u8; 3]) -> [u8; 3] {
        // The span between the two is shorter than from black to white, so
        // midtones lean towards the ink to stay as readable as they were.
        const LEAN: f32 = 1.5;
        let ink = Lab::from(Rgb(color));
        let lightness = ink.l.clamp(0.0, 1.0).powf(LEAN);
        let mix = |paper: f32, ink_color: f32| ink_color + (paper - ink_color) * lightness;
        Lab {
            l: mix(self.background.l, self.foreground.l),
            a: mix(self.background.a, self.foreground.a) + ink.a,
            b: mix(self.background.b, self.foreground.b) + ink.b,
        }
        .to_rgb()
    }
}

/// Oklab (Björn Ottosson, 2020).
#[derive(Debug, Clone, Copy)]
struct Lab {
    l: f32,
    a: f32,
    b: f32,
}

impl From<Rgb<u8>> for Lab {
    fn from(Rgb(color): Rgb<u8>) -> Self {
        let [r, g, b] = color.map(|value| {
            let value = f32::from(value) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        let long = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let medium = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let short = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        Self {
            l: 0.210_454_26 * long + 0.793_617_8 * medium - 0.004_072_047 * short,
            a: 1.977_998_5 * long - 2.428_592_2 * medium + 0.450_593_7 * short,
            b: 0.025_904_037 * long + 0.782_771_77 * medium - 0.808_675_77 * short,
        }
    }
}

impl Lab {
    fn to_rgb(self) -> [u8; 3] {
        let l = (self.l + 0.396_337_78 * self.a + 0.215_803_76 * self.b).powi(3);
        let m = (self.l - 0.105_561_346 * self.a - 0.063_854_17 * self.b).powi(3);
        let s = (self.l - 0.089_484_18 * self.a - 1.291_485_5 * self.b).powi(3);
        [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
        .map(|value| {
            let value = value.clamp(0.0, 1.0);
            let encoded = if value <= 0.003_130_8 {
                value * 12.92
            } else {
                1.055 * value.powf(1.0 / 2.4) - 0.055
            };
            channel(encoded * 255.0)
        })
    }
}

/// Tints an area without costing the text on it any contrast.
fn tint(image: &mut RgbaImage, highlight: &Highlight, scale: f32) {
    let window = Window::new(&highlight.rect, scale, image);
    let Some((paper, ink)) = paper_and_ink(image, &window) else {
        return;
    };
    let [r, g, b, alpha] = highlight.color.0.map(|value| f32::from(value) / 255.0);
    let color = [r, g, b];
    let width = index(pixels(image.width()));
    let rows = image
        .chunks_exact_mut(width * 4)
        .take(window.y1)
        .skip(window.y0)
        .map(|row| &mut row[window.x0 * 4..window.x1 * 4]);

    if luma(paper) > 0.5 {
        // Multiplying, like a felt marker: black stays black.
        let factors = color.map(|color| 1.0 - (1.0 - color) * alpha);
        for pixel in rows.flat_map(|row| row.as_chunks_mut::<4>().0) {
            for (value, factor) in pixel.iter_mut().zip(factors) {
                *value = channel(f32::from(*value) * factor);
            }
        }
        return;
    }

    // There is no such trick on dark paper. A bright marker would swallow
    // light text, so there the text changes color.
    let mix = |from: f32, to: f32, share: f32| from + (to - from) * share;
    let marker: [f32; 3] =
        std::array::from_fn(|at| mix(f32::from(paper[at]) / 255.0, color[at], alpha));
    let text = if (luma(ink) - brightness(marker)).abs() > 0.4 {
        ink
    } else if brightness(marker) > 0.5 {
        [0; 3]
    } else {
        [255; 3]
    };
    // Signed, since the ink on a dim ground can be darker than the ground.
    let span = luma(ink) - luma(paper);
    for pixel in rows.flat_map(|row| row.as_chunks_mut::<4>().0) {
        let distance = luma([pixel[0], pixel[1], pixel[2]]) - luma(paper);
        let coverage = if span.abs() > 0.02 {
            (distance / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        for (at, value) in pixel.iter_mut().take(3).enumerate() {
            *value = channel(mix(marker[at], f32::from(text[at]) / 255.0, coverage) * 255.0);
        }
    }
}

fn brightness([r, g, b]: [f32; 3]) -> f32 {
    0.299 * r + 0.587 * g + 0.114 * b
}

/// Perceived brightness from 0 to 1.
fn luma(color: [u8; 3]) -> f32 {
    brightness(color.map(|value| f32::from(value) / 255.0))
}

/// The color an area is mostly made of, and the one furthest from it.
fn paper_and_ink(image: &RgbaImage, window: &Window) -> Option<([u8; 3], [u8; 3])> {
    const SAMPLES: usize = 1_024;
    let step = (window.area() / SAMPLES).isqrt().max(1);
    let mut colors: Vec<[u8; 3]> = (window.y0..window.y1)
        .step_by(step)
        .flat_map(|y| (window.x0..window.x1).step_by(step).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [r, g, b, _] = pixel(image, x, y);
            [r, g, b]
        })
        .collect();
    // Text covers well under half of the box around it.
    colors.sort_by(|a, b| luma(*a).total_cmp(&luma(*b)));
    let paper = *colors.get(colors.len() / 2)?;
    let (darkest, brightest) = (*colors.first()?, *colors.last()?);
    let ink = if luma(brightest) - luma(paper) > luma(paper) - luma(darkest) {
        brightest
    } else {
        darkest
    };
    Some((paper, ink))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: Rgb<u8> = Rgb([0x1A, 0x1B, 0x26]);
    const LIGHT: Rgb<u8> = Rgb([0xC0, 0xCA, 0xF5]);

    fn near(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1)
    }

    #[test]
    fn night_maps_paper_and_ink_to_the_theme() {
        let night = Night::new(DARK, LIGHT);
        assert!(
            near(night.map([255; 3]), DARK.0),
            "{:?}",
            night.map([255; 3])
        );
        assert!(near(night.map([0; 3]), LIGHT.0), "{:?}", night.map([0; 3]));
    }

    #[test]
    fn night_keeps_hues_apart() {
        let night = Night::new(DARK, LIGHT);
        let [r, g, b] = night.map([220, 30, 30]);
        assert!(r > g && r > b, "red turned into {r} {g} {b}");
        let [r, g, b] = night.map([20, 140, 40]);
        assert!(g > r && g > b, "green turned into {r} {g} {b}");
        let [r, g, b] = night.map([20, 40, 200]);
        assert!(b > r && b > g, "blue turned into {r} {g} {b}");
    }

    #[test]
    fn the_color_memo_agrees_with_the_mapping() {
        let night = Night::new(DARK, LIGHT);
        let mut memo = Memo::new(&night);
        for seed in 0..60_000_u32 {
            let [r, g, b, _] = seed.wrapping_mul(2_654_435_761).to_le_bytes();
            let mut pixel = [r, g, b, 255];
            memo.recolor(&mut pixel);
            assert_eq!(pixel[..3], night.map([r, g, b]));
        }
    }

    #[test]
    fn raster_size_follows_the_page_and_respects_the_ceilings() {
        assert_eq!(raster_size((612.0, 792.0), 1_224), (1_224, 1_584));
        let (width, height) = raster_size((612.0, 792.0), u32::MAX);
        assert!(pixels(width) * pixels(height) <= MAX_RASTER_AREA * 1.01);
        // A web page saved as a single sheet is far taller than any raster.
        let (width, height) = raster_size((600.0, 200_000.0), 1_600);
        assert!(height <= 16_384 && width >= 49, "{width}x{height}");
        assert_eq!(raster_size((1.0e9, 1.0), 800), (800, 1));
        assert_eq!(raster_size((1.0, 1.0e9), 800), (1, 16_384));
    }
}
