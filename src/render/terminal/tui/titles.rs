//! Document titles set in the theme's own heading font.
//!
//! A terminal has one text size, so hierarchy usually comes down to color.
//! With a graphics protocol, level one and two headings can be real type. How
//! many rows a title needs is worked out here from font metrics, before
//! anything is drawn, so the page never shifts when the picture arrives. The
//! ordinary text stays in the layout underneath, where search, selection, and
//! copying find it.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use ab_glyph::{Font as _, FontVec};
use image::DynamicImage;
use unicode_properties::UnicodeEmoji as _;
use unicode_width::UnicodeWidthChar;

use crate::theme::ResolvedTheme;

use super::super::model::Rgb;
use super::diagrams::{SVG_LIMITS, raster_svg};

/// Terminal rows per line of a title.
const ROWS: u32 = 2;
/// Large type looks loose at its natural spacing. In ems.
const TRACKING: f32 = -0.012;
/// Room for one glyph of Noto Color Emoji. In ems.
const EMOJI: f32 = 1.35;

/// A title broken into lines, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Title {
    lines: Vec<String>,
    /// Font size in pixels.
    em: f32,
    pub(super) cols: u16,
    pub(super) rows: u16,
}

type Faces = HashMap<(String, u16), Option<Arc<FontVec>>>;

/// The bundled face nearest to what the theme asks for.
fn face(family: &str, weight: u16) -> Option<Arc<FontVec>> {
    static FACES: LazyLock<Mutex<Faces>> = LazyLock::new(Mutex::default);
    let mut faces = FACES.lock().unwrap_or_else(PoisonError::into_inner);
    faces
        .entry((family.to_string(), weight))
        .or_insert_with(|| {
            let data = crate::fonts::bundled_face(family, weight)?;
            FontVec::try_from_vec(data).ok().map(Arc::new)
        })
        .clone()
}

fn font_of(theme: &ResolvedTheme) -> (&str, u16) {
    let fonts = &theme.tokens.fonts;
    let weight = if fonts.heading_weight == 0 {
        700
    } else {
        fonts.heading_weight
    };
    (&fonts.heading, weight)
}

/// Fit a title into `max_cols`. `None` leaves it to ordinary text: levels
/// three and up, scripts the bundled fonts don't cover, and words too long for
/// the column.
pub(super) fn set_title(
    text: &str,
    level: u8,
    max_cols: usize,
    theme: &ResolvedTheme,
    cell: (u32, u32),
) -> Option<Title> {
    let line_px = pixels(cell.1 * ROWS);
    let em = line_px
        * match level {
            1 => 0.72,
            2 => 0.56,
            _ => return None,
        };
    let (family, weight) = font_of(theme);
    let face = face(family, weight)?;
    let advance = |ch: char| advance(&face, ch, em);
    let measure = |text: &str| text.chars().map(advance).sum::<Option<f32>>();

    let limit = pixels(u32::try_from(max_cols).ok()?.checked_mul(cell.0)?);
    let space = advance(' ')?;
    let mut lines: Vec<(String, f32)> = Vec::new();
    for word in text.split_whitespace() {
        let width = measure(word)?;
        // Shaping can come out a hair wider than the sum of the parts.
        if width * 1.02 > limit {
            return None;
        }
        match lines.last_mut() {
            Some((line, used)) if (*used + space + width) * 1.02 <= limit => {
                line.push(' ');
                line.push_str(word);
                *used += space + width;
            }
            _ => lines.push((word.to_string(), width)),
        }
    }
    let widest = lines.iter().map(|(_, width)| *width).fold(0.0, f32::max);
    if widest <= 0.0 {
        return None;
    }
    let cols = whole(widest * 1.02 / pixels(cell.0)).min(u16::try_from(max_cols).ok()?);
    let rows = u16::try_from(lines.len()).ok()?.checked_mul(2)?;
    Some(Title {
        lines: lines.into_iter().map(|(line, _)| line).collect(),
        em,
        cols,
        rows,
    })
}

/// Draw a title at exactly the size of its cells.
pub(super) fn title_image(
    title: &Title,
    theme: &ResolvedTheme,
    cell: (u32, u32),
    page: Rgb,
    ink: Rgb,
) -> Option<DynamicImage> {
    let (family, weight) = font_of(theme);
    let face = face(family, weight)?;
    let line_px = pixels(cell.1 * ROWS);
    let width = u32::from(title.cols) * cell.0;
    let height = u32::from(title.rows) * cell.1;
    // Sit low in the rows, close to what the heading introduces.
    let baseline = line_px - 0.25 * title.em - 0.02 * line_px;
    let mut svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}'>\
         <g font-family=\"'{}', sans-serif\" font-weight='{weight}' font-size='{}' \
         letter-spacing='{}' fill='#{:02x}{:02x}{:02x}'>",
        family.replace(['\'', '"', '<', '&'], ""),
        title.em,
        TRACKING * title.em,
        ink.0,
        ink.1,
        ink.2,
    );
    let mut y = baseline;
    for line in &title.lines {
        // Each piece is placed on its own. In one run of text, usvg answers a
        // glyph the font lacks by setting the whole run in some font that has
        // it, and the title comes out in the code font.
        let mut x = 0.0;
        for (text, emoji) in segments(line, &face) {
            let width: f32 = text
                .chars()
                .filter_map(|ch| advance(&face, ch, title.em))
                .sum();
            let lead = text.chars().take_while(|ch| *ch == ' ');
            let lead: f32 = lead.filter_map(|ch| advance(&face, ch, title.em)).sum();
            let text = text.trim().replace('&', "&amp;").replace('<', "&lt;");
            let font = if emoji {
                " font-family='Noto Color Emoji'"
            } else {
                ""
            };
            let _ = write!(svg, "<text x='{}' y='{y}'{font}>{text}</text>", x + lead);
            x += width;
        }
        y += line_px;
    }
    svg.push_str("</g></svg>");
    raster_svg(svg.as_bytes(), page, SVG_LIMITS)
}

/// How far a character moves the pen. `None` when no bundled font has it.
fn advance(face: &FontVec, ch: char, em: f32) -> Option<f32> {
    if ch.width().unwrap_or(0) == 0 {
        return Some(0.0);
    }
    let glyph = face.glyph_id(ch);
    if glyph.0 != 0 {
        return Some((face.h_advance_unscaled(glyph) / face.units_per_em()? + TRACKING) * em);
    }
    is_emoji(ch).then_some(EMOJI * em)
}

/// Split a line into text and emoji. Joiners and variation selectors stay with
/// what they modify.
fn segments(line: &str, face: &FontVec) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for ch in line.chars() {
        let joins = ch.width().unwrap_or(0) == 0;
        let emoji = !joins && face.glyph_id(ch).0 == 0;
        match out.last_mut() {
            Some((text, kind)) if joins || *kind == emoji => text.push(ch),
            _ => out.push((ch.to_string(), emoji)),
        }
    }
    out
}

/// Whether the bundled emoji font is the one to draw this. Other symbols that
/// the heading font lacks are left to the terminal. Goes by Unicode's list,
/// because opening the font takes longer than everything else on the way to the
/// first screen.
fn is_emoji(ch: char) -> bool {
    ch.is_emoji_char() && !TOO_NEW.contains(&ch)
}

/// Emoji that came out after the bundled font.
const TOO_NEW: [char; 16] = [
    '\u{1f6d8}',
    '\u{1f6d9}',
    '\u{1fa8a}',
    '\u{1fa8b}',
    '\u{1fa8c}',
    '\u{1fa8d}',
    '\u{1fa8e}',
    '\u{1fac8}',
    '\u{1facc}',
    '\u{1facd}',
    '\u{1fadd}',
    '\u{1faea}',
    '\u{1faeb}',
    '\u{1faef}',
    '\u{1faf9}',
    '\u{1fafa}',
];

/// Pixel counts here are at most a few thousand, well inside `f32`.
#[allow(clippy::cast_precision_loss, clippy::as_conversions)]
fn pixels(px: u32) -> f32 {
    px as f32
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions
)]
fn whole(value: f32) -> u16 {
    value.ceil().clamp(1.0, f32::from(u16::MAX)) as u16
}

#[cfg(test)]
mod tests {
    use image::GenericImageView as _;

    use super::super::diagrams::FONTDB;
    use super::*;

    const CELL: (u32, u32) = (10, 20);

    fn theme() -> ResolvedTheme {
        super::super::load_theme_or_default("silk-dark")
    }

    #[test]
    fn titles_wrap_at_the_column() {
        let theme = theme();
        let short = set_title("Hello there", 1, 72, &theme, CELL).expect("fits");
        assert_eq!((short.lines.len(), short.rows), (1, 2));
        assert!(short.cols > 11, "larger than plain text: {}", short.cols);
        let long = "Reading Markdown in the terminal and printing it beautifully";
        let long = set_title(long, 1, 40, &theme, CELL).expect("wraps");
        assert!(long.lines.len() > 1);
        assert_eq!(usize::from(long.rows), long.lines.len() * 2);
        assert!(long.cols <= 40);
    }

    #[test]
    fn what_the_fonts_cannot_draw_stays_text() {
        let theme = theme();
        assert!(set_title("\u{6f22}\u{5b57}", 1, 72, &theme, CELL).is_none());
        assert!(set_title("SilkPrint \u{2726}", 1, 72, &theme, CELL).is_none());
        assert!(set_title("Third", 3, 72, &theme, CELL).is_none());
        assert!(set_title("supercalifragilistic", 1, 10, &theme, CELL).is_none());
        assert!(set_title("", 1, 72, &theme, CELL).is_none());
        assert!(set_title("\u{1f48e} silkprint", 1, 72, &theme, CELL).is_some());
    }

    #[test]
    fn pictures_fill_their_cells_and_nothing_is_cut_off() {
        let page = Rgb(0, 0, 0);
        for info in crate::theme::builtin::list_themes() {
            let theme = super::super::load_theme_or_default(info.name);
            for (level, text) in [
                (1, "WAVE & <flow> jpg"),
                (2, "\u{1f48e} Typography"),
                (2, "\u{26a1} Quick Start"),
            ] {
                let title = set_title(text, level, 72, &theme, CELL).expect(info.name);
                let image = title_image(&title, &theme, CELL, page, Rgb(255, 255, 255))
                    .expect("drawn")
                    .to_rgb8();
                let size = (u32::from(title.cols) * 10, u32::from(title.rows) * 20);
                assert_eq!(image.dimensions(), size, "{}", info.name);
                let inked = |x: u32, y: u32| image.get_pixel(x, y).0 != [0, 0, 0];
                assert!((0..size.0).any(|x| (0..size.1).any(|y| inked(x, y))));
                // The last column and the outer rows stay clear.
                assert!(!(0..size.1).any(|y| inked(size.0 - 1, y)), "{}", info.name);
                assert!(!(0..size.0).any(|x| inked(x, 0) || inked(x, size.1 - 1)));
            }
        }
    }

    #[test]
    fn a_missing_glyph_does_not_change_the_font_around_it() {
        // JetBrains Mono has a bolt and nothing bundled but the emoji font has
        // a gem. The words after them should come out the same either way.
        let theme = theme();
        let words = |text: &str| {
            let title = set_title(text, 1, 72, &theme, CELL).expect("fits");
            let ink = Rgb(255, 255, 255);
            let image = title_image(&title, &theme, CELL, Rgb(0, 0, 0), ink).expect("drawn");
            let after = image.width() * 2 / 5;
            image
                .to_rgb8()
                .view(after, 0, image.width() - after, image.height())
                .to_image()
        };
        let same = words("\u{26a1} Quick Start") == words("\u{1f48e} Quick Start");
        assert!(same);
    }

    #[test]
    fn the_emoji_font_has_every_other_emoji() {
        use ab_glyph::FontRef;
        use resvg::usvg::fontdb::{Family, Query};

        let id = FONTDB
            .query(&Query {
                families: &[Family::Name("Noto Color Emoji")],
                ..Query::default()
            })
            .expect("bundled");
        let missing = FONTDB.with_face_data(id, |data, index| {
            let font = FontRef::try_from_slice_and_index(data, index).expect("a font");
            ('\u{80}'..=char::MAX)
                .filter(|ch| ch.is_emoji_char() && font.glyph_id(*ch).0 == 0)
                .collect::<Vec<_>>()
        });
        assert_eq!(missing.as_deref(), Some(TOO_NEW.as_slice()));
    }
}
