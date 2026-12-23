//! First pass over a page: collect its characters, locate its images, and
//! decide whether it is safe to rasterize.
//!
//! Hayro ships no text extractor, but its interpreter hands every glyph to a
//! [`Device`] with a transform and a Unicode value, which is all layout needs.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::Instant;

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::pattern::Pattern;
use hayro::hayro_interpret::{
    BlendMode, CacheKey, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    Paint, SoftMask, TransformExt, interpret_page,
};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::{self, Affine, BezPath, PathEl, Shape};
use unicode_normalization::UnicodeNormalization;

use super::figures::{Kind, Mark};
use super::geometry::cast::{count, f32_from, pixels};
use super::geometry::{Point, Rect, page_size};
use super::guard::{self, Refusal};
use super::prose;
use super::worker::Engine;

/// Glyph space units per em.
const EM: f64 = 1000.0;
/// Marks kept per page. A figure with more than that has been found by then.
const MARK_LIMIT: usize = 50_000;
/// What to add around a path for the width of its stroke, in points.
const LINE: f64 = 0.75;
/// Drawing operations between two looks at the clock.
const OPS_PER_CHECK: u32 = 256;

/// Which way a line of text runs on the page.
///
/// Layout works in a local frame where `along` grows in reading direction and
/// `across` grows from one line to the next, so rotated text and vertical CJK
/// go through the same code as everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Flow {
    Right,
    Down,
    Left,
    Up,
}

impl Flow {
    pub const ALL: [Self; 4] = [Self::Right, Self::Down, Self::Left, Self::Up];

    /// The nearest axis, or `None` for text set at a slant.
    fn from_advance(dx: f64, dy: f64) -> Option<Self> {
        const SLANT: f64 = 0.2;
        if dy.abs() <= dx.abs() * SLANT {
            Some(if dx >= 0.0 { Self::Right } else { Self::Left })
        } else if dx.abs() <= dy.abs() * SLANT {
            Some(if dy >= 0.0 { Self::Down } else { Self::Up })
        } else {
            None
        }
    }

    /// Page position to `(along, across)`.
    pub fn local(self, point: Point) -> (f32, f32) {
        match self {
            Self::Right => (point.x, point.y),
            Self::Down => (point.y, -point.x),
            Self::Left => (-point.x, -point.y),
            Self::Up => (-point.y, point.x),
        }
    }

    /// The page box covering a span of `along` and `across`.
    pub fn page_rect(self, along: (f32, f32), across: (f32, f32)) -> Rect {
        let corner = |a: f32, c: f32| match self {
            Self::Right => (a, c),
            Self::Down => (-c, a),
            Self::Left => (-a, -c),
            Self::Up => (c, -a),
        };
        let (x0, y0) = corner(along.0, across.0);
        let (x1, y1) = corner(along.1, across.1);
        Rect::new(x0, y0, x1, y1)
    }
}

/// One character, positioned in the local frame of its [`Flow`].
#[derive(Debug, Clone, Copy)]
pub(super) struct RawChar {
    pub ch: char,
    pub flow: Flow,
    /// Extent along the line.
    pub start: f32,
    pub end: f32,
    /// Baseline position across the lines.
    pub base: f32,
    /// Font size in points, after every transform.
    pub size: f32,
    pub face: u16,
    /// A space glyph came right before this one.
    pub spaced: bool,
}

/// What is known about a font, indexed by [`RawChar::face`].
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Face {
    /// Clearly heavier than the font most of the page is set in.
    pub bold: bool,
    pub mono: bool,
}

/// Where a raster image lands on the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ImageArea {
    pub rect: Rect,
    /// Drawn by a character, as emoji are.
    pub in_text: bool,
}

pub(super) struct Scan {
    pub chars: Vec<RawChar>,
    pub faces: Vec<Face>,
    pub images: Vec<ImageArea>,
    /// Everything drawn that isn't text, up to a limit.
    pub marks: Vec<Mark>,
    pub refusal: Option<Refusal>,
}

/// Interprets `page` without drawing anything.
pub(super) fn scan_page<'a>(engine: &Engine<'a>, page: &Page<'a>) -> Scan {
    let (width, height) = page_size(page);
    let bounds = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
    let mut context = Context::new(
        page.initial_transform(true).to_kurbo(),
        bounds,
        &engine.text_cache,
        page.xref(),
        engine.interpreter.clone(),
    );
    let mut scanner = Scanner::new(Rect::new(0.0, 0.0, width, height));

    // The scanner stops the interpreter by unwinding, the only way out of it.
    // What was collected so far is still good.
    let finished = catch_unwind(AssertUnwindSafe(|| {
        interpret_page(page, &mut context, &mut scanner);
    }));
    if let Err(payload) = finished
        && !payload.is::<OutOfTime>()
    {
        resume_unwind(payload);
    }
    scanner.finish()
}

struct OutOfTime;

/// What a font looks like, sampled from the glyphs a page uses. Names and
/// flags are missing or wrong too often to rely on.
#[derive(Default)]
struct FaceProbe {
    is_monospace: bool,
    narrowest: f32,
    widest: f32,
    /// Letters sampled so far.
    letters: Vec<char>,
    /// Sum of their stroke widths, in glyph space.
    ink: f32,
    chars: usize,
}

impl FaceProbe {
    const SAMPLES: usize = 8;

    fn add(&mut self, ch: char, advance: f32, glyph: &Glyph<'_>) {
        self.chars += 1;
        if self.letters.is_empty() {
            self.narrowest = advance;
        }
        self.narrowest = self.narrowest.min(advance);
        self.widest = self.widest.max(advance);
        if self.letters.len() < Self::SAMPLES && !self.letters.contains(&ch) {
            self.letters.push(ch);
            if let Glyph::Outline(outline) = glyph {
                self.ink += stroke_width(&outline.outline());
            }
        }
    }

    fn weight(&self) -> f32 {
        self.ink / count(self.letters.len().max(1))
    }

    fn is_mono(&self) -> bool {
        self.is_monospace || (self.letters.len() >= 5 && self.widest - self.narrowest < 1.0)
    }
}

/// Average thickness of a shape: a long bar of width `w` has an area of
/// `w * length` and a perimeter of about `2 * length`.
fn stroke_width(outline: &BezPath) -> f32 {
    let perimeter = outline.perimeter(1.0);
    if perimeter > 0.0 {
        f32_from(outline.area().abs() * 2.0 / perimeter)
    } else {
        0.0
    }
}

struct Scanner {
    page: Rect,
    deadline: Instant,
    ops: u32,
    chars: Vec<RawChar>,
    /// Where the most recent run starts in `chars`.
    last_run: usize,
    spaced: bool,
    probes: Vec<FaceProbe>,
    face_ids: HashMap<u128, u16>,
    images: Vec<ImageArea>,
    marks: Vec<Mark>,
    clips: Vec<Rect>,
    /// Depth inside patterns, masks and glyph programs, whose contents are
    /// vetted but are not page content.
    nested: u32,
    /// Whether the outermost of these is a glyph.
    in_glyph: bool,
    vetted: HashSet<u128>,
    refusal: Option<Refusal>,
}

impl Scanner {
    fn new(page: Rect) -> Self {
        Self {
            page,
            deadline: Instant::now() + guard::SCAN_LIMIT,
            ops: 0,
            chars: Vec::new(),
            last_run: 0,
            spaced: false,
            probes: Vec::new(),
            face_ids: HashMap::new(),
            images: Vec::new(),
            marks: Vec::new(),
            clips: Vec::new(),
            nested: 0,
            in_glyph: false,
            vetted: HashSet::new(),
            refusal: None,
        }
    }

    fn finish(self) -> Scan {
        let typical = self
            .probes
            .iter()
            .filter(|probe| !probe.is_mono())
            .max_by_key(|probe| probe.chars)
            .map_or(f32::INFINITY, FaceProbe::weight);
        let faces = self
            .probes
            .iter()
            .map(|probe| Face {
                bold: probe.weight() > typical * 1.25,
                mono: probe.is_mono(),
            })
            .collect();
        Scan {
            chars: self.chars,
            faces,
            marks: self.marks,
            images: self.images,
            refusal: self.refusal,
        }
    }

    fn tick(&mut self) {
        self.ops += 1;
        if self.ops.is_multiple_of(OPS_PER_CHECK) && Instant::now() > self.deadline {
            self.refuse(Refusal(
                "content that takes too long to interpret".to_owned(),
            ));
            // Unlike `panic!`, this does not run the panic hook.
            resume_unwind(Box::new(OutOfTime));
        }
    }

    fn refuse(&mut self, refusal: Refusal) {
        self.refusal.get_or_insert(refusal);
    }

    fn clip(&self) -> Rect {
        self.clips.last().copied().unwrap_or(self.page)
    }

    fn push_clip(&mut self, bounds: kurbo::Rect) {
        let bounds = rect_from(bounds);
        let clip = self.clip().intersect(&bounds).unwrap_or_default();
        self.clips.push(clip);
    }

    fn sees_marks(&self) -> bool {
        self.nested == 0 && self.marks.len() < MARK_LIMIT
    }

    /// Notes something that was drawn, as far as it can be seen.
    fn mark(&mut self, bounds: Rect, kind: Kind) {
        if let Some(rect) = self.clip().intersect(&bounds) {
            self.marks.push(Mark { rect, kind });
        }
    }

    fn vet_mask(&mut self, mask: Option<&SoftMask<'_>>) {
        if let Some(mask) = mask
            && self.vetted.insert(mask.cache_key())
        {
            self.nested += 1;
            mask.interpret(self);
            self.nested -= 1;
        }
    }

    fn vet_paint(&mut self, paint: &Paint<'_>) {
        let Paint::Pattern(pattern) = paint else {
            return;
        };
        let Pattern::Tiling(tiling) = pattern.as_ref() else {
            return;
        };
        let across = (tiling.bbox.width() / f64::from(tiling.x_step.abs())).ceil();
        let down = (tiling.bbox.height() / f64::from(tiling.y_step.abs())).ceil();
        if across * down > guard::MAX_TILE_COPIES {
            self.refuse(Refusal(
                "a pattern with too many overlapping tiles".to_owned(),
            ));
        }
        if self.vetted.insert(pattern.cache_key()) {
            self.nested += 1;
            tiling.interpret(self, Affine::IDENTITY);
            self.nested -= 1;
        }
    }

    fn face_of(&mut self, glyph: &Glyph<'_>) -> u16 {
        // Type 3 fonts have no key that lasts, and no outlines to measure.
        let (key, is_monospace) = match glyph {
            Glyph::Type3(_) => (0, false),
            Glyph::Outline(outline) => {
                let key = outline.identifier().font_key();
                if let Some(id) = self.face_ids.get(&key) {
                    return *id;
                }
                let is_monospace = outline.font_data().is_some_and(|data| data.is_monospace);
                (key, is_monospace)
            }
        };
        if let Some(id) = self.face_ids.get(&key) {
            return *id;
        }
        let id = u16::try_from(self.probes.len()).unwrap_or(u16::MAX);
        if id < u16::MAX {
            self.probes.push(FaceProbe {
                is_monospace,
                ..FaceProbe::default()
            });
            self.face_ids.insert(key, id);
        }
        id
    }

    fn collect(&mut self, run: &GlyphRun<'_, '_>, transform: Affine) {
        let Some(first) = run.glyphs().first() else {
            return;
        };
        let face = self.face_of(first);
        let vertical = run.writing_mode() == WritingMode::Vertical;
        let steady = has_steady_width(run);
        let begin = self.chars.len();

        for glyph in run.glyphs() {
            if self.chars.len() >= guard::MAX_GLYPHS {
                break;
            }
            let Some(cell) = Cell::new(glyph, transform * glyph.transform(), vertical, steady)
            else {
                continue;
            };
            let text = readable(glyph.as_unicode().or_else(|| bitmap_font_text(glyph)));
            self.probe(face, &text, cell.advance, glyph);

            let mut letters: Vec<char> = text.chars().collect();
            // Everything is collected in the order it is printed.
            if letters.iter().any(|ch| prose::is_rtl(*ch)) {
                letters.reverse();
            }
            let width = (cell.end - cell.start) / count(letters.len()).max(1.0);
            for (index, ch) in letters.into_iter().enumerate() {
                if ch == ' ' {
                    self.spaced = true;
                    continue;
                }
                let start = cell.start + width * count(index);
                let placed = RawChar {
                    ch,
                    flow: cell.flow,
                    start,
                    end: start + width,
                    base: cell.base,
                    size: cell.size,
                    face,
                    spaced: self.spaced,
                };
                if self.is_on_page(&placed) {
                    self.chars.push(placed);
                    self.spaced = false;
                }
            }
        }
        self.drop_restrike(begin);
    }

    /// Forgets the run that starts at `begin` if it repeats the one before it.
    /// Filled-and-stroked text arrives twice, and poor man's bold is the same
    /// string printed again a fraction of a point to the side.
    fn drop_restrike(&mut self, begin: usize) {
        let previous = std::mem::replace(&mut self.last_run, begin);
        let (earlier, latest) = self.chars.split_at(begin);
        let earlier = earlier.get(previous..).unwrap_or_default();
        let near = |a: f32, b: f32, size: f32| (a - b).abs() < size * 0.12;
        if !latest.is_empty()
            && earlier.len() == latest.len()
            && earlier.iter().zip(latest).all(|(a, b)| {
                a.ch == b.ch
                    && a.flow == b.flow
                    && near(a.start, b.start, a.size)
                    && near(a.base, b.base, a.size)
            })
        {
            self.chars.truncate(begin);
            self.last_run = previous;
        }
    }

    fn probe(&mut self, face: u16, text: &str, advance: f32, glyph: &Glyph<'_>) {
        let mut letters = text.chars();
        if let (Some(ch), None) = (letters.next(), letters.next())
            && ch.is_alphanumeric()
            && let Some(probe) = self.probes.get_mut(usize::from(face))
        {
            probe.add(ch, advance, glyph);
        }
    }

    fn is_on_page(&self, placed: &RawChar) -> bool {
        let rect = placed.flow.page_rect(
            (placed.start, placed.end),
            (placed.base - placed.size * 0.5, placed.base),
        );
        let middle = Point::new(
            f32::midpoint(rect.x0, rect.x1),
            f32::midpoint(rect.y0, rect.y1),
        );
        self.page.contains(middle)
    }
}

/// The space a glyph takes up in its line.
struct Cell {
    flow: Flow,
    start: f32,
    end: f32,
    base: f32,
    size: f32,
    /// Advance in glyph space, before any transform.
    advance: f32,
}

impl Cell {
    fn new(glyph: &Glyph<'_>, matrix: Affine, vertical: bool, steady: bool) -> Option<Self> {
        let [a, b, ..] = matrix.as_coeffs();
        let advance = match glyph {
            Glyph::Outline(outline) => outline.advance_width(),
            Glyph::Type3(shape) => shape.advance_width(),
        }
        .unwrap_or(0.0);

        let unit = a.hypot(b);
        // Height above the baseline, ignoring the shear of a synthetic italic.
        let size = f32_from(matrix.determinant().abs() / unit * EM);
        let origin = matrix.translation();
        if !size.is_finite() || size < 0.5 || !origin.is_finite() {
            return None;
        }
        let origin = Point::new(f32_from(origin.x), f32_from(origin.y));

        if vertical {
            // The origin sits at the glyph's own baseline; a vertical cell is
            // one em tall and hangs around it.
            let (along, across) = Flow::Down.local(origin);
            return Some(Self {
                flow: Flow::Down,
                start: along - size * 0.88,
                end: along + size * 0.12,
                base: across - size * 0.25,
                size,
                advance,
            });
        }

        let flow = Flow::from_advance(a, b)?;
        // Substitute fonts are squeezed glyph by glyph to match the widths the
        // document declares. The declared width already accounts for that.
        let scale = if steady {
            f32_from(unit)
        } else {
            size / 1000.0
        };
        let (along, base) = flow.local(origin);
        Some(Self {
            flow,
            start: along,
            end: along + (advance * scale).max(0.0),
            base,
            size,
            advance,
        })
    }
}

/// Whether every glyph in the run has the same horizontal scale.
fn has_steady_width(run: &GlyphRun<'_, '_>) -> bool {
    let mut widths = run.glyphs().iter().map(|glyph| {
        let [a, b, ..] = glyph.transform().as_coeffs();
        a.hypot(b)
    });
    let first = widths.next().unwrap_or_default();
    widths.all(|width| (width - first).abs() <= first * 1e-3)
}

/// Reads the bitmap fonts of older TeX papers, which say nothing about Unicode
/// but whose codes are ASCII, plus ligatures below it.
fn bitmap_font_text(glyph: &Glyph<'_>) -> Option<BfString> {
    let Glyph::Type3(shape) = glyph else {
        return None;
    };
    let code = shape.char_code();
    let ch = match code {
        11 | 27 => '\u{FB00}',
        12 | 28 => '\u{FB01}',
        13 | 29 => '\u{FB02}',
        14 | 30 => '\u{FB03}',
        15 | 31 => '\u{FB04}',
        32..=126 => char::from_u32(code)?,
        _ => return None,
    };
    Some(BfString::Char(ch))
}

/// Turns a glyph's Unicode mapping into text worth searching: ligatures and
/// presentation forms are spelled out, symbol-font code points are translated,
/// and unmapped glyphs become U+FFFD so that they stay visible as a gap.
fn readable(unicode: Option<BfString>) -> String {
    let source = match unicode {
        None => return '\u{FFFD}'.to_string(),
        Some(BfString::Char(ch)) => ch.to_string(),
        Some(BfString::String(text)) => text.nfc().collect(),
    };
    let mut out = String::with_capacity(source.len());
    for ch in source.chars() {
        match ch {
            '\u{AD}' => out.push('-'),
            '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}' => {}
            '\u{F0B7}' => out.push('\u{2022}'),
            '\u{F0A7}' => out.push('\u{25AA}'),
            // Symbol fonts park ASCII in the private use area.
            '\u{F021}'..='\u{F07E}' => {
                out.extend(char::from_u32(u32::from(ch) - 0xF000));
            }
            // Latin ligatures, Hebrew and Arabic forms, and the radicals and
            // compatibility ideographs that stand in for ordinary CJK.
            '\u{FB00}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFC}'
            | '\u{2E80}'..='\u{2FD5}'
            | '\u{F900}'..='\u{FAFF}' => out.extend(std::iter::once(ch).nfkc()),
            _ if ch.is_whitespace() => out.push(' '),
            _ if ch.is_control() => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Whether a path only runs along the edges of the page, like a rule or a box.
fn is_straight(path: &BezPath, transform: Affine) -> bool {
    let mut last = kurbo::Point::ZERO;
    path.elements().iter().all(|element| match element {
        PathEl::MoveTo(to) => {
            last = transform * *to;
            true
        }
        PathEl::LineTo(to) => {
            let to = transform * *to;
            let step = to - last;
            last = to;
            step.x.abs().min(step.y.abs()) < 0.5
        }
        PathEl::ClosePath => true,
        PathEl::QuadTo(..) | PathEl::CurveTo(..) => false,
    })
}

/// Whether a path is a box with round corners: it follows its bounds, and has
/// curves but no slanted lines. An outline can be a path around the line.
fn is_rounded_box(path: &BezPath, transform: Affine, bounds: kurbo::Rect) -> bool {
    const NEAR: f64 = 0.5;
    const LINE: f64 = 4.0;
    let mut sides = 0;
    let mut last = kurbo::Point::ZERO;
    let is_along = path.elements().iter().all(|element| {
        let (to, is_line) = match element {
            PathEl::MoveTo(to) | PathEl::QuadTo(_, to) | PathEl::CurveTo(_, _, to) => (*to, false),
            PathEl::LineTo(to) => (*to, true),
            PathEl::ClosePath => return true,
        };
        let to = transform * to;
        let step = to - last;
        last = to;
        if is_line && step.hypot() > NEAR {
            sides += 1;
        }
        let from_edge = (to.x - bounds.x0)
            .min(bounds.x1 - to.x)
            .min(to.y - bounds.y0)
            .min(bounds.y1 - to.y);
        from_edge < LINE && (!is_line || step.x.abs().min(step.y.abs()) < NEAR)
    });
    is_along && sides >= 2
}

fn rect_from(rect: kurbo::Rect) -> Rect {
    Rect::new(
        f32_from(rect.x0),
        f32_from(rect.y0),
        f32_from(rect.x1),
        f32_from(rect.y1),
    )
}

impl<'a> Device<'a> for Scanner {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, _: &DrawMode) {
        self.tick();
        if self.sees_marks() {
            let bounds = props.transform.transform_rect_bbox(path.bounding_box());
            let kind = if is_straight(path, props.transform) {
                Kind::Straight
            } else if is_rounded_box(path, props.transform, bounds) {
                Kind::Rounded
            } else {
                Kind::Shape
            };
            self.mark(rect_from(bounds.inflate(LINE, LINE)), kind);
        }
        self.vet_mask(props.soft_mask.as_ref());
        self.vet_paint(&props.paint);
    }

    fn draw_rect(&mut self, rect: &kurbo::Rect, props: DrawProps<'a>, _: &DrawMode) {
        self.tick();
        if self.sees_marks() {
            let bounds = props.transform.transform_rect_bbox(*rect);
            self.mark(rect_from(bounds.inflate(LINE, LINE)), Kind::Straight);
        }
        self.vet_mask(props.soft_mask.as_ref());
        self.vet_paint(&props.paint);
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        self.tick();
        self.push_clip(clip.path.bounding_box());
    }

    fn push_clip_rect(&mut self, rect: &kurbo::Rect) {
        self.tick();
        self.push_clip(*rect);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        mask: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
        self.tick();
        self.vet_mask(mask.as_ref());
    }

    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        self.tick();
        self.vet_mask(props.soft_mask.as_ref());
        self.vet_paint(&props.paint);
        for glyph in run.glyphs() {
            // Not worth remembering: what a glyph draws depends on the resources
            // around it, which its key leaves out.
            if let Glyph::Type3(shape) = &**glyph {
                let in_glyph = std::mem::replace(&mut self.in_glyph, self.nested == 0);
                self.nested += 1;
                shape.interpret(self, props.transform, glyph.transform(), &props.paint);
                self.nested -= 1;
                self.in_glyph = in_glyph;
            }
        }
        if self.nested == 0 {
            self.collect(run, props.transform);
        }
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        self.tick();
        self.vet_mask(props.soft_mask.as_ref());
        let (width, height) = (image.width(), image.height());
        let (stream, is_raster) = match &image {
            Image::Raster(raster) => (raster.stream(), true),
            Image::Stencil(stencil) => (stencil.stream(), false),
        };
        match (guard::vet_image(stream), &image) {
            (Err(refusal), _) => self.refuse(refusal),
            // The paint, which can hold images as well, only comes with the
            // decoded stencil.
            (Ok(()), Image::Stencil(stencil)) => {
                stencil.with_stencil(|_, paint| self.vet_paint(paint), None);
            }
            (Ok(()), Image::Raster(_)) => {}
        }
        // Patterns and masks draw pictures as well, but not where they show.
        let in_text = self.in_glyph && self.nested == 1;
        if is_raster && (in_text || self.nested == 0) {
            let size = kurbo::Size::new(f64::from(pixels(width)), f64::from(pixels(height)));
            let area = rect_from(props.transform.transform_rect_bbox(size.to_rect()));
            if let Some(rect) = self.clip().intersect(&area) {
                self.images.push(ImageArea { rect, in_text });
                if !in_text {
                    self.mark(rect, Kind::Image);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(ch: char) -> String {
        readable(Some(BfString::Char(ch)))
    }

    #[test]
    fn ligatures_and_symbol_fonts_become_plain_text() {
        assert_eq!(read('\u{FB03}'), "ffi");
        assert_eq!(read('\u{F0B7}'), "\u{2022}");
        assert_eq!(read('\u{F041}'), "A");
        assert_eq!(read('\u{2F00}'), "\u{4E00}");
        assert_eq!(read('\u{A0}'), " ");
        assert_eq!(read('\u{200B}'), "");
        assert_eq!(readable(None), "\u{FFFD}");
    }

    #[test]
    fn local_frames_round_trip() {
        for flow in Flow::ALL {
            let (a0, c0) = flow.local(Point::new(10.0, 20.0));
            let (a1, c1) = flow.local(Point::new(30.0, 50.0));
            assert_eq!(
                flow.page_rect((a0, a1), (c0, c1)),
                Rect::new(10.0, 20.0, 30.0, 50.0)
            );
        }
    }
}
