//! Page rasterization, night recoloring and highlights.

use std::collections::HashMap;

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
    /// The page's own background becomes `background`, black on it (or white,
    /// if it is dark) becomes `foreground`, and everything in between keeps
    /// its hue. Photographs are left alone.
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
        let (emoji, images): (Vec<_>, Vec<_>) = images.iter().partition(|area| area.in_text);
        let window = |area: &ImageArea| Window::new(&area.rect, scale, image);
        let photos: Vec<Window> = images
            .into_iter()
            .map(window)
            .filter(|window| is_photo(image, window))
            .collect();
        let night = Night::new(background, foreground, paper_of(image));
        let emoji = lift_emoji(image, emoji.into_iter().map(window), &night);
        recolor(image, &night, &photos);
        let samples: &mut [u8] = image;
        for (at, color) in emoji {
            samples[at..at + 3].copy_from_slice(&color);
        }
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

/// Emoji the way they look on recolored paper, as samples of the image and
/// their new colors. They keep their own colors, but their edges fade into the
/// page around them, so the page has to be taken out of those.
fn lift_emoji(
    image: &RgbaImage,
    windows: impl Iterator<Item = Window>,
    night: &Night,
) -> Vec<(usize, [u8; 3])> {
    // A picture as large as the page isn't an emoji, and any number of them may
    // be stacked.
    let page = index(pixels(image.width())) * index(pixels(image.height()));
    let mut left = page;
    let mut lifted = Vec::new();
    for window in windows.filter(|window| window.area() < page / 4) {
        if let Some(rest) = left.checked_sub(window.area()) {
            left = rest;
            lift(image, &window, night, &mut lifted);
        }
    }
    lifted
}

fn lift(image: &RgbaImage, window: &Window, night: &Night, lifted: &mut Vec<(usize, [u8; 3])>) {
    let (width, height) = (window.x1 - window.x0, window.y1 - window.y0);
    let color = |at: usize| {
        let [r, g, b, _] = pixel(image, window.x0 + at % width, window.y0 + at / width);
        [r, g, b].map(f32::from)
    };
    let around = |at: usize, reach: usize| {
        let (x, y) = (at % width, at / width);
        let rows = y.saturating_sub(reach)..(y + reach + 1).min(height);
        rows.flat_map(move |row| {
            let columns = x.saturating_sub(reach)..(x + reach + 1).min(width);
            columns.map(move |column| row * width + column)
        })
    };
    // Within `reach` of the frame around the emoji.
    let is_outer = |at: usize, reach: usize| {
        let (x, y) = (at % width, at / width);
        x < reach || y < reach || x + reach >= width || y + reach >= height
    };

    // The page is what reaches in from the frame in one color.
    let mut open: Vec<usize> = (0..window.area()).filter(|at| is_outer(*at, 1)).collect();
    let (paper, _) = most_common(open.iter().map(|at| color(*at).map(channel)));
    let new_paper = night.map(paper).map(f32::from);
    let paper = paper.map(f32::from);
    let mut is_paper = vec![false; window.area()];
    while let Some(at) = open.pop() {
        if !is_paper[at] && distance(color(at), paper) < 3.0 {
            is_paper[at] = true;
            open.extend(around(at, 1));
        }
    }

    let row = index(pixels(image.width()));
    for at in (0..window.area()).filter(|at| !is_paper[*at]) {
        let touches = |reach| is_outer(at, reach) || around(at, reach).any(|near| is_paper[near]);
        let mut new = color(at);
        if touches(2) {
            // An edge pixel is part page and part emoji. The emoji's part has
            // the color of the neighbor that is least like the page.
            let inner = around(at, 1).map(color);
            let inner = inner.max_by(|a, b| distance(*a, paper).total_cmp(&distance(*b, paper)));
            let inner = inner.unwrap_or(new);
            let share = distance(new, paper) / distance(inner, paper).max(1.0);
            let mixed = mix(paper, inner, share);
            // Further in, it may just as well be a light part of the emoji.
            if touches(1) || distance(new, mixed) < 24.0 {
                new = mix(new_paper, inner, share);
            }
        }
        let (x, y) = (window.x0 + at % width, window.y0 + at / width);
        lifted.push(((y * row + x) * 4, new.map(channel)));
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let [r, g, b] = std::array::from_fn(|i| a[i] - b[i]);
    (r * r + g * g + b * b).sqrt()
}

fn mix(from: [f32; 3], to: [f32; 3], share: f32) -> [f32; 3] {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share)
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

/// The color that comes up most, and how often. Black if there are none.
fn most_common(colors: impl Iterator<Item = [u8; 3]>) -> ([u8; 3], usize) {
    let mut counts: HashMap<[u8; 3], usize> = HashMap::new();
    for color in colors {
        *counts.entry(color).or_default() += 1;
    }
    let ranked = counts
        .into_iter()
        .max_by_key(|(color, count)| (*count, *color));
    ranked.unwrap_or_default()
}

/// The color a page is printed on: the most common one, if it could be. Slides
/// and themed documents have paper of any color, and dark ones are no news.
fn paper_of(image: &RgbaImage) -> Rgb<u8> {
    const SAMPLES: usize = 4_096;
    /// How colorful paper can be. More is a cover or a picture.
    const COLORFUL: f32 = 0.1;
    const WHITE: Rgb<u8> = Rgb([255; 3]);
    let step = (image.as_raw().len() / 4 / SAMPLES).isqrt().max(1);
    let samples: Vec<[u8; 3]> = image
        .enumerate_rows()
        .step_by(step)
        .flat_map(|(_, row)| row.step_by(step))
        .map(|(_, _, Rgba([r, g, b, _]))| [*r, *g, *b])
        .collect();
    // Scans are never quite even, so look for similar colors first.
    let similar = |color: [u8; 3]| color.map(|value| value >> 3);
    let (shade, count) = most_common(samples.iter().map(|color| similar(*color)));
    if count * 5 <= samples.len() {
        return WHITE;
    }
    let shades = samples.into_iter().filter(|color| similar(*color) == shade);
    let paper = Rgb(most_common(shades).0);
    let Lab { l, a, b } = paper.into();
    let is_paper = a.hypot(b) < COLORFUL && !(0.4..0.8).contains(&l);
    if is_paper { paper } else { WHITE }
}

/// Maps the page's colors onto those of a theme.
///
/// Lightness is interpolated between the two target colors and the hue is
/// carried over, in Oklab, so that a red stays red and equally readable.
struct Night {
    /// What becomes of blank paper. It has to match what surrounds the page to
    /// the bit, or its edges show.
    blank: ([u8; 3], [u8; 3]),
    background: Lab,
    foreground: Lab,
    paper: Lab,
    /// Lightness of the page's ink.
    ink: f32,
    /// How far midtones lean towards the ink.
    lean: f32,
}

impl Night {
    fn new(background: Rgb<u8>, foreground: Rgb<u8>, paper: Rgb<u8>) -> Self {
        let blank = (paper.0, background.0);
        let paper = Lab::from(paper);
        let (background, foreground) = (Lab::from(background), Lab::from(foreground));
        let ink = if paper.l > 0.5 { 0.0 } else { 1.0 };
        let is_flipped = (paper.l > ink) != (background.l > foreground.l);
        Self {
            blank,
            background,
            foreground,
            paper,
            ink,
            // The span between the two is shorter than from black to white, so
            // midtones have to change more to stay as readable as they were.
            lean: if is_flipped { 1.5 } else { 1.0 },
        }
    }

    fn map(&self, color: [u8; 3]) -> [u8; 3] {
        if color == self.blank.0 {
            return self.blank.1;
        }
        let color = Lab::from(Rgb(color));
        // From 0 for ink to 1 for paper, and a little more for what is even
        // further from the ink than the paper is.
        let share = ((color.l - self.ink) / (self.paper.l - self.ink)).clamp(0.0, 1.1);
        let blend = share.powf(self.lean);
        let mix = |paper: f32, ink: f32| ink + (paper - ink) * blend;
        // Without the tint it has from the paper.
        let tint = share.min(1.0);
        Lab {
            l: mix(self.background.l, self.foreground.l),
            a: mix(self.background.a, self.foreground.a) + color.a - self.paper.a * tint,
            b: mix(self.background.b, self.foreground.b) + color.b - self.paper.b * tint,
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
        let night = Night::new(DARK, LIGHT, Rgb([255; 3]));
        assert!(
            near(night.map([255; 3]), DARK.0),
            "{:?}",
            night.map([255; 3])
        );
        assert!(near(night.map([0; 3]), LIGHT.0), "{:?}", night.map([0; 3]));
    }

    #[test]
    fn night_keeps_hues_apart() {
        let night = Night::new(DARK, LIGHT, Rgb([255; 3]));
        let [r, g, b] = night.map([220, 30, 30]);
        assert!(r > g && r > b, "red turned into {r} {g} {b}");
        let [r, g, b] = night.map([20, 140, 40]);
        assert!(g > r && g > b, "green turned into {r} {g} {b}");
        let [r, g, b] = night.map([20, 40, 200]);
        assert!(b > r && b > g, "blue turned into {r} {g} {b}");
    }

    #[test]
    fn a_dark_page_stays_dark_and_becomes_light_in_a_light_theme() {
        let paper = Rgb([0x14, 0x12, 0x2A]);
        let night = Night::new(DARK, LIGHT, paper);
        assert_eq!(night.map(paper.0), DARK.0);
        assert!(near(night.map([255; 3]), LIGHT.0));
        let day = Night::new(LIGHT, DARK, paper);
        assert_eq!(day.map(paper.0), LIGHT.0);
        assert!(near(day.map([255; 3]), DARK.0));
    }

    #[test]
    fn paper_is_what_most_of_the_page_shows() {
        // A page with some text, and a picture on a quarter of it.
        let page = |paper: [u8; 3], picture: [u8; 3]| {
            RgbaImage::from_fn(300, 400, |x, y| {
                let [r, g, b] = if x < 150 && y < 200 {
                    picture
                } else if y % 12 < 2 && x % 3 == 0 {
                    [120; 3]
                } else {
                    paper
                };
                Rgba([r, g, b, 255])
            })
        };
        let (cream, navy) = ([250, 244, 228], [20, 18, 42]);
        let red = [200, 30, 30];
        for paper in [[255; 3], cream, navy, [0; 3]] {
            assert_eq!(paper_of(&page(paper, red)).0, paper);
        }
        // A cover is not paper, and neither is a gray picture.
        assert_eq!(paper_of(&page(red, red)).0, [255; 3]);
        assert_eq!(paper_of(&page([140; 3], red)).0, [255; 3]);
    }

    #[test]
    fn the_color_memo_agrees_with_the_mapping() {
        let night = Night::new(DARK, LIGHT, Rgb([255; 3]));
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
