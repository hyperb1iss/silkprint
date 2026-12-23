//! Page-space geometry: points (1/72 inch), origin top-left, after rotation.

use hayro::hayro_syntax::page::Page;

/// A position on a page, in points from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// An axis-aligned box on a page, in points from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    /// Builds a box from two opposite corners, in any order.
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }

    pub fn contains(&self, point: Point) -> bool {
        (self.x0..=self.x1).contains(&point.x) && (self.y0..=self.y1).contains(&point.y)
    }

    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// The shared area, or `None` when the boxes do not overlap.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let shared = Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        };
        (shared.x0 < shared.x1 && shared.y0 < shared.y1).then_some(shared)
    }
}

/// Coordinates stay within this many points of the origin, far beyond the
/// largest page there can be. Arithmetic on them stays finite.
const FARTHEST: f32 = 1e9;

/// The size of a page, turned the way it is shown.
pub(super) fn page_size(page: &Page<'_>) -> (f32, f32) {
    let (width, height) = page.render_dimensions();
    (width.min(FARTHEST), height.min(FARTHEST))
}

/// The only numeric casts in the PDF reader. All of them saturate and turn NaN
/// into zero, which is what a hostile coordinate should become.
#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(super) mod cast {
    pub fn f32_from(value: f64) -> f32 {
        let value = value as f32;
        if value.is_nan() {
            return 0.0;
        }
        value.clamp(-super::FARTHEST, super::FARTHEST)
    }

    pub fn count(value: usize) -> f32 {
        value as f32
    }

    pub fn pixels(value: u32) -> f32 {
        value as f32
    }

    /// Rounds to the nearest whole pixel.
    pub fn round(value: f32) -> u32 {
        value.round() as u32
    }

    /// Rounds to the nearest index.
    pub fn index(value: f32) -> usize {
        value.round() as usize
    }

    /// Rounds a 0..=255 channel.
    pub fn channel(value: f32) -> u8 {
        value.round() as u8
    }

    /// Rounds to a signed grid cell.
    pub fn cell(value: f32) -> i32 {
        value.round() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::cast;

    #[test]
    fn casts_saturate_and_swallow_nan() {
        assert!(cast::f32_from(f64::NAN).abs() < f32::EPSILON);
        assert!(cast::f32_from(f64::INFINITY).is_finite());
        assert!(cast::f32_from(f64::MIN).is_finite());
        assert_eq!(cast::round(-4.0), 0);
        assert_eq!(cast::round(f32::INFINITY), u32::MAX);
        assert_eq!(cast::index(f32::NAN), 0);
        assert_eq!(cast::channel(300.0), 255);
    }
}
