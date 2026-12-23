//! Finds the pictures on a page: photos, plots and drawings.
//!
//! PDFs don't mark them. What gives one away is ink that isn't text, close
//! together, with curves or images in it. Tables and boxes around text are
//! ink too, so when in doubt the answer is no: a missed figure leaves its
//! labels in the text, but a table taken for a figure would lose data.

use super::geometry::cast::index;
use super::geometry::{Point, Rect};
use super::text::PageText;

/// Something drawn on the page that isn't text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Mark {
    pub rect: Rect,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Image,
    /// Has curves or slanted lines, which tables don't.
    Shape,
    /// A box with round corners. It can be part of a flowchart, but also the
    /// background of some code.
    Rounded,
    /// Rules, boxes and bars.
    Straight,
}

/// Ink this close together, in points, is part of the same thing.
const REACH: f32 = 6.0;
/// The most cells along one side of the page.
const FINEST: f32 = 300.0;
/// Anything smaller is a decoration.
const SMALLEST: (f32, f32) = (40.0, 32.0);
/// How much of a figure text may cover. Prose covers about 0.8 of its place.
const CROWDED: f32 = 0.4;
/// The same for ink without any curves, which is more likely a table.
const SPARSE: f32 = 0.15;

/// How far a caption is from its figure, in points.
const CAPTION_REACH: f32 = 48.0;

/// Boxes around the figures of a page, labels included, from top to bottom.
pub(super) fn find(page: (f32, f32), marks: &[Mark], text: &PageText) -> Vec<Rect> {
    let is_background = |rect: &Rect| rect.width() > page.0 * 0.9 && rect.height() > page.1 * 0.9;
    let marks: Vec<Mark> = marks
        .iter()
        .filter(|mark| !is_background(&mark.rect))
        .copied()
        .collect();
    let mut lines: Vec<Label> = text
        .lines()
        .map(|line| Label {
            rect: line.rect(),
            size: line.font_size(),
            chars: line.text().chars().count(),
            is_caption: super::reflow::is_caption(line.text()),
            names_figure: line.text().to_lowercase().starts_with("fig"),
        })
        .collect();

    let (marks, asides) = sort_boxes(marks, &lines);
    let body = body_size(&lines);
    lines.retain(|line| !asides.iter().any(|aside| contains(aside, &line.rect)));
    let (found, scraps): (Vec<Cluster>, Vec<Cluster>) = clusters(page, &marks)
        .into_iter()
        .partition(|cluster| cluster.is_figure(&lines));
    let mut figures: Vec<Rect> = found
        .into_iter()
        .map(|cluster| with_labels(cluster.rect, &scraps, &lines, body))
        .collect();
    // Parts of one figure, such as plots side by side.
    while let Some((a, b)) = touching(&figures) {
        let merged = figures[a].union(&figures[b]);
        figures.swap_remove(b);
        figures[a] = merged;
    }
    figures.sort_by(|a, b| a.y0.total_cmp(&b.y0).then(a.x0.total_cmp(&b.x0)));
    figures
}

/// A line of text, as far as figures care.
#[derive(Debug, Clone, Copy)]
struct Label {
    rect: Rect,
    size: f32,
    chars: usize,
    is_caption: bool,
    names_figure: bool,
}

/// Whether a line of text belongs to a figure.
pub(super) fn contains(figure: &Rect, line: &Rect) -> bool {
    figure.contains(middle(line))
}

fn middle(rect: &Rect) -> Point {
    Point::new(
        f32::midpoint(rect.x0, rect.x1),
        f32::midpoint(rect.y0, rect.y1),
    )
}

fn grown(rect: &Rect, by: f32) -> Rect {
    Rect::new(rect.x0 - by, rect.y0 - by, rect.x1 + by, rect.y1 + by)
}

/// Tells boxes in a drawing from those around text, such as code or a note.
///
/// What's left of the marks says `Rounded` for boxes that are only a drawing
/// along with something else. Boxes that stand on their own come back apart,
/// because they are never part of the figure next to them.
fn sort_boxes(mut marks: Vec<Mark>, lines: &[Label]) -> (Vec<Mark>, Vec<Rect>) {
    /// How close something gets to a box it's connected with, in points.
    const TOUCH: f32 = 3.0;
    /// More boxes than this aren't notes.
    const MANY: usize = 200;

    let mut boxes: Vec<Rect> = Vec::new();
    for mark in marks.iter_mut().filter(|mark| mark.kind == Kind::Rounded) {
        let mut on_it = lines.iter().filter(|line| is_on(&line.rect, &mark.rect));
        let Some(first) = on_it.next() else {
            mark.kind = Kind::Shape;
            continue;
        };
        if mark.rect.height() < first.size * 1.5 {
            // Tight around a few words: code in a sentence or in a table.
            mark.kind = Kind::Straight;
        } else if !boxes.iter().any(|known| is_same(known, &mark.rect)) {
            boxes.push(mark.rect);
        }
    }
    if boxes.is_empty() || boxes.len() > MANY {
        return (marks, Vec::new());
    }

    for mark in &mut marks {
        let near = |place: &&Rect| grown(place, TOUCH).intersect(&mark.rect).is_some();
        match mark.kind {
            Kind::Shape if boxes.iter().any(|place| is_edge(&mark.rect, place)) => {
                mark.kind = Kind::Straight;
            }
            // A line from one box to another.
            Kind::Straight
                if mark.rect.width().min(mark.rect.height()) < 4.0
                    && !boxes.iter().any(|place| is_inside(&mark.rect, place))
                    && boxes.iter().filter(near).count() == 2 =>
            {
                mark.kind = Kind::Shape;
            }
            _ => {}
        }
    }
    let is_aside = |place: &Rect| {
        let reach = grown(place, TOUCH);
        marks.iter().all(|mark| {
            reach.intersect(&mark.rect).is_none()
                || is_inside(&mark.rect, place)
                    && matches!(mark.kind, Kind::Rounded | Kind::Straight)
        })
    };
    let asides: Vec<Rect> = boxes.iter().filter(|it| is_aside(it)).copied().collect();
    marks.retain(|mark| !asides.iter().any(|aside| is_inside(&mark.rect, aside)));
    (marks, asides)
}

/// Whether a line of text is written on a box, or runs through it.
fn is_on(line: &Rect, place: &Rect) -> bool {
    let overlap = line.x1.min(place.x1) - line.x0.max(place.x0);
    let middle = middle(line).y;
    overlap > line.width().min(place.width()) * 0.5 && place.y0 < middle && middle < place.y1
}

/// How far the lines around a box and its background can be apart, in points.
const NEAR: f32 = 4.0;

fn is_inside(inner: &Rect, outer: &Rect) -> bool {
    let outer = grown(outer, NEAR);
    outer.x0 <= inner.x0 && outer.y0 <= inner.y0 && inner.x1 <= outer.x1 && inner.y1 <= outer.y1
}

fn is_same(a: &Rect, b: &Rect) -> bool {
    is_inside(a, b) && is_inside(b, a)
}

/// Whether a mark is one edge of a box, or several of them in one path. Round
/// corners make a curve of it, and it can leave them out.
fn is_edge(mark: &Rect, place: &Rect) -> bool {
    /// How much of a side it has to cover.
    const SPAN: f32 = 0.6;
    let is_at = |a: f32, b: f32| (a - b).abs() < NEAR;
    let is_beside = is_at(mark.x0, place.x0) || is_at(mark.x1, place.x1);
    let is_along = is_at(mark.y0, place.y0) || is_at(mark.y1, place.y1);
    let (is_flat, is_upright) = (mark.height() < NEAR * 2.0, mark.width() < NEAR * 2.0);
    is_same(mark, place)
        || is_inside(mark, place)
            && (is_upright && is_beside && mark.height() > place.height() * SPAN
                || is_flat && is_along && mark.width() > place.width() * SPAN)
}

#[derive(Debug)]
struct Cluster {
    rect: Rect,
    images: f32,
    shapes: usize,
    /// Boxes with text on them.
    boxes: usize,
    /// How many of the shapes only outline the whole.
    frames: usize,
    straight: usize,
}

impl Cluster {
    /// How much of it text covers.
    fn density(&self, lines: &[Label]) -> f32 {
        let text: f32 = lines
            .iter()
            .filter(|line| contains(&self.rect, &line.rect))
            .map(|line| line.rect.width() * line.rect.height().min(line.size))
            .sum();
        text / (self.rect.width() * self.rect.height()).max(1.0)
    }

    /// Whether this is text in a box: lines that run most of the way across
    /// take up a good part of the height.
    fn is_text(&self, lines: &[Label]) -> bool {
        let height: f32 = lines
            .iter()
            .filter(|line| contains(&self.rect, &line.rect))
            .filter(|line| line.chars > 20 && line.rect.width() > self.rect.width() * 0.5)
            .map(|line| line.size)
            .sum();
        height > self.rect.height() * 0.2
    }

    fn is_figure(&self, lines: &[Label]) -> bool {
        let (width, height) = (self.rect.width(), self.rect.height());
        if width < SMALLEST.0 || height < SMALLEST.1 {
            return false;
        }
        let density = self.density(lines);
        if self.images > width * height * 0.2 {
            return density < CROWDED;
        }
        if self.is_text(lines) {
            return false;
        }
        // A box around text is no drawing, but an empty one is.
        let has_text = density > 0.0;
        let drawn = self.shapes - if has_text { self.frames } else { 0 };
        if drawn > 0 && drawn + self.boxes >= 3 {
            return density < CROWDED;
        }
        // Could be a bar chart, but tables are far more common.
        let around = Rect::new(
            self.rect.x0,
            self.rect.y0 - CAPTION_REACH,
            self.rect.x1,
            self.rect.y1 + CAPTION_REACH,
        );
        let is_captioned = lines.iter().any(|line| {
            line.is_caption && line.names_figure && around.intersect(&line.rect).is_some()
        });
        self.straight >= 8 && density < SPARSE && is_captioned
    }
}

/// Groups marks that are close to each other.
fn clusters(page: (f32, f32), marks: &[Mark]) -> Vec<Cluster> {
    // Neighboring cells count as touching, so gaps can be up to twice as wide.
    let cell = (REACH / 2.0).max(page.0.max(page.1) / FINEST);
    let (cols, rows) = (index(page.0 / cell) + 1, index(page.1 / cell) + 1);
    let at = |x: f32, y: f32| (index(x / cell).min(cols - 1), index(y / cell).min(rows - 1));

    // Counts change at the corners of every mark; running sums over them then
    // say how many marks are on each cell, however large those are.
    let mut ink = vec![0_i64; (cols + 1) * (rows + 1)];
    for Mark { rect, .. } in marks {
        let (left, top) = at(rect.x0, rect.y0);
        let (right, bottom) = at(rect.x1, rect.y1);
        ink[top * (cols + 1) + left] += 1;
        ink[top * (cols + 1) + right + 1] -= 1;
        ink[(bottom + 1) * (cols + 1) + left] -= 1;
        ink[(bottom + 1) * (cols + 1) + right + 1] += 1;
    }
    for spot in 1..ink.len() {
        if spot % (cols + 1) != 0 {
            ink[spot] += ink[spot - 1];
        }
    }
    for spot in cols + 1..ink.len() {
        ink[spot] += ink[spot - (cols + 1)];
    }

    // Number the connected areas.
    let mut area = vec![usize::MAX; ink.len()];
    let mut clusters: Vec<Option<Cluster>> = Vec::new();
    let mut open = Vec::new();
    for start in 0..ink.len() {
        if ink[start] <= 0 || area[start] != usize::MAX {
            continue;
        }
        let number = clusters.len();
        clusters.push(None);
        area[start] = number;
        open.push(start);
        while let Some(spot) = open.pop() {
            let (col, row) = (spot % (cols + 1), spot / (cols + 1));
            for y in row.saturating_sub(1)..=(row + 1).min(rows - 1) {
                for x in col.saturating_sub(1)..=(col + 1).min(cols - 1) {
                    let next = y * (cols + 1) + x;
                    if ink[next] > 0 && area[next] == usize::MAX {
                        area[next] = number;
                        open.push(next);
                    }
                }
            }
        }
    }

    for Mark { rect, kind } in marks {
        let (left, top) = at(rect.x0, rect.y0);
        let Some(slot) = clusters.get_mut(area[top * (cols + 1) + left]) else {
            continue;
        };
        let cluster = slot.get_or_insert(Cluster {
            rect: *rect,
            images: 0.0,
            shapes: 0,
            boxes: 0,
            frames: 0,
            straight: 0,
        });
        cluster.rect = cluster.rect.union(rect);
        match kind {
            Kind::Image => cluster.images += rect.width() * rect.height(),
            Kind::Shape => cluster.shapes += 1,
            Kind::Rounded => cluster.boxes += 1,
            Kind::Straight => cluster.straight += 1,
        }
    }
    for Mark { rect, kind } in marks {
        let (left, top) = at(rect.x0, rect.y0);
        let slot = clusters.get_mut(area[top * (cols + 1) + left]);
        if let Some(cluster) = slot.and_then(Option::as_mut)
            && *kind == Kind::Shape
            && (is_same(rect, &cluster.rect) || is_edge(rect, &cluster.rect))
        {
            cluster.frames += 1;
        }
    }
    clusters.into_iter().flatten().collect()
}

/// Grows a figure over what surrounds it: labels, such as the numbers on an
/// axis, and parts that are too plain to be figures of their own.
fn with_labels(figure: Rect, scraps: &[Cluster], lines: &[Label], body: f32) -> Rect {
    /// How far off a label can be, in points.
    const REACH: f32 = 12.0;
    let is_part = |scrap: &Cluster, out: &Rect| {
        scrap.rect.width() < out.width()
            && scrap.rect.height() < out.height()
            && scrap.rect.width().min(scrap.rect.height()) > 2.0
            && scrap.density(lines) < CROWDED
            // Text on nothing but rules and bars is a row of a table.
            && (scrap.images > 0.0 || scrap.shapes > 0 || scrap.density(lines) == 0.0)
    };
    let mut out = figure;
    for _ in 0..4 {
        let near = grown(&out, REACH);
        let before = out;
        for line in lines {
            // The last row of a table right above isn't one.
            let in_table = |scrap: &Cluster| contains(&scrap.rect, &line.rect);
            let is_label = line.size < body * 0.95
                && line.chars < 60
                && line.rect.width() < out.width()
                && !line.is_caption
                && !scraps.iter().any(in_table);
            if is_label && near.contains(middle(&line.rect)) {
                out = out.union(&line.rect);
            }
        }
        for scrap in scraps {
            if is_part(scrap, &out) && near.intersect(&scrap.rect).is_some() {
                out = out.union(&scrap.rect);
            }
        }
        if out == before {
            break;
        }
    }
    out
}

/// The size most of the page is set in.
fn body_size(lines: &[Label]) -> f32 {
    let mut sizes: Vec<(f32, usize)> = lines.iter().map(|line| (line.size, line.chars)).collect();
    sizes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = sizes.iter().map(|(_, chars)| chars).sum::<usize>() / 2;
    let mut seen = 0;
    sizes
        .into_iter()
        .find(|(_, chars)| {
            seen += chars;
            seen > half
        })
        .map_or(0.0, |(size, _)| size)
}

/// Two figures with little between them, the lower number first.
fn touching(figures: &[Rect]) -> Option<(usize, usize)> {
    for (a, first) in figures.iter().enumerate() {
        for (b, second) in figures.iter().enumerate().skip(a + 1) {
            if grown(first, 10.0).intersect(&grown(second, 10.0)).is_some() {
                return Some((a, b));
            }
        }
    }
    None
}
