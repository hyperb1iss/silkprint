//! Terminal colors derived from a theme.
//!
//! PDF hierarchy comes from type size, so many themes give headings and body
//! text the same color. A terminal has one size, so color has to carry that
//! hierarchy instead. The palette derives the ladder, and it resolves the
//! theme's opacities against the page so tinted fills stay legible.

use crate::theme::ResolvedTheme;

use super::model::{AlertKind, Rgb};
use super::style::parse_hex;

/// WCAG AA for normal text; below this a color pair gets corrected.
const MIN_CONTRAST: f64 = 4.5;
/// Colors closer than this read as the same color at text size.
const DISTINCT: u32 = 60;

/// Everything the terminal draws with, resolved to concrete colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub page: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub faint: Rgb,
    pub accent: Rgb,
    pub accent2: Rgb,
    /// Code panels and other raised surfaces.
    pub panel: Rgb,
    pub stripe: Rgb,
    pub highlight_bg: Rgb,
    pub highlight_fg: Rgb,
    pub headings: [Rgb; 6],
    alerts: [Rgb; 5],
}

impl Palette {
    pub fn new(theme: &ResolvedTheme) -> Self {
        let t = &theme.tokens;
        let text = parse_hex(&t.text.color).unwrap_or(Rgb(0xe0, 0xe0, 0xf0));
        let page = parse_hex(&t.page.background).unwrap_or_else(|| {
            if luminance(text) > 0.5 {
                Rgb(0x12, 0x12, 0x1e)
            } else {
                Rgb(0xff, 0xff, 0xff)
            }
        });
        let accent = parse_hex(&t.links.color).unwrap_or(text);
        let accent2 = [
            &t.headings.color,
            &t.title_page.title_color,
            &t.blockquote.border_color,
            &t.alerts.important_color,
            &t.alerts.tip_color,
        ]
        .into_iter()
        .filter_map(|value| parse_hex(value))
        .find(|c| distance(*c, accent) > DISTINCT && distance(*c, text) > DISTINCT)
        .unwrap_or_else(|| mix(accent, text, 0.45));

        let muted = parse_hex(&t.images.caption_color)
            .filter(|c| contrast(*c, page) >= 3.0)
            .unwrap_or_else(|| mix(text, page, 0.4));
        let raised = mix(page, text, 0.06);
        let panel = parse_hex(&t.code_block.background)
            .filter(|c| distance(*c, page) > 6)
            .unwrap_or(raised);
        let stripe = parse_hex(&t.table.stripe_background)
            .filter(|c| distance(*c, page) > 3)
            .unwrap_or_else(|| mix(page, text, 0.035));

        let fill = parse_hex(&t.highlight.fill).map_or(accent, |color| {
            mix(page, color, t.highlight.fill_opacity.clamp(0.0, 1.0))
        });
        let marked = readable(parse_hex(&t.highlight.text_color).unwrap_or(text), fill);

        let alert = |value: &str| parse_hex(value).unwrap_or(accent);
        Self {
            page,
            text,
            muted,
            faint: mix(page, text, 0.22),
            accent,
            accent2,
            panel,
            stripe,
            highlight_bg: fill,
            highlight_fg: marked,
            headings: heading_ladder(theme, page, text, accent, accent2),
            alerts: [
                alert(&t.alerts.note_color),
                alert(&t.alerts.tip_color),
                alert(&t.alerts.important_color),
                alert(&t.alerts.warning_color),
                alert(&t.alerts.caution_color),
            ],
        }
    }

    pub fn heading(&self, level: u8) -> Rgb {
        self.headings[usize::from(level.clamp(1, 6)) - 1]
    }

    pub fn alert(&self, kind: AlertKind) -> Rgb {
        let idx = match kind {
            AlertKind::Note => 0,
            AlertKind::Tip => 1,
            AlertKind::Important => 2,
            AlertKind::Warning => 3,
            AlertKind::Caution => 4,
        };
        self.alerts[idx]
    }

    /// The page with a breath of `color` in it, for tinted panels.
    pub fn tint(&self, color: Rgb) -> Rgb {
        mix(self.page, color, 0.09)
    }

    pub fn is_dark(&self) -> bool {
        luminance(self.page) < 0.4
    }
}

/// Per-level heading colors. What the theme says goes, as on paper. Where that
/// is hardly another color than the text, the accents stand in, since a
/// terminal has no larger type to tell headings by.
fn heading_ladder(
    theme: &ResolvedTheme,
    page: Rgb,
    text: Rgb,
    accent: Rgb,
    accent2: Rgb,
) -> [Rgb; 6] {
    let h = &theme.tokens.headings;
    let own = [
        &h.h1.color,
        &h.h2.color,
        &h.h3.color,
        &h.h4.color,
        &h.h5.color,
        &h.h6.color,
    ];
    let is_distinct = |color: &Rgb| distance(*color, text) > DISTINCT;
    let shared = parse_hex(&h.color);
    let own = own.map(|color| parse_hex(color).filter(|c| is_distinct(c) && Some(*c) != shared));
    let (lead, second) = match shared.filter(is_distinct) {
        Some(color) => (color, own[1].unwrap_or(color)),
        None if distance(accent, accent2) > DISTINCT => (accent, accent2),
        None => (accent, accent),
    };
    let ladder = [
        lead,
        second,
        mix(lead, text, 0.35),
        mix(second, text, 0.55),
        mix(text, page, 0.15),
        mix(text, page, 0.3),
    ];
    std::array::from_fn(|i| readable(own[i].unwrap_or(ladder[i]), page))
}

/// Linear blend from `a` to `b`; `t = 0` is all `a`.
pub fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let channel = |x: u8, y: u8| {
        let value = f64::from(x) + (f64::from(y) - f64::from(x)) * t.clamp(0.0, 1.0);
        to_byte(value)
    };
    Rgb(channel(a.0, b.0), channel(a.1, b.1), channel(a.2, b.2))
}

#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn to_byte(value: f64) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// `color` pushed toward black or white until it reads on `bg`.
pub fn readable(color: Rgb, bg: Rgb) -> Rgb {
    let target = if luminance(bg) > 0.18 {
        Rgb(0, 0, 0)
    } else {
        Rgb(255, 255, 255)
    };
    (0..=10u8)
        .map(|step| mix(color, target, f64::from(step) / 10.0))
        .find(|candidate| contrast(*candidate, bg) >= MIN_CONTRAST)
        .unwrap_or(target)
}

/// WCAG relative luminance.
pub fn luminance(Rgb(r, g, b): Rgb) -> f64 {
    let linear = |c: u8| {
        let s = f64::from(c) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// WCAG contrast ratio, 1.0 to 21.0.
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn distance(a: Rgb, b: Rgb) -> u32 {
    u32::from(a.0.abs_diff(b.0)) + u32::from(a.1.abs_diff(b.1)) + u32::from(a.2.abs_diff(b.2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::builtin::list_themes;

    fn palettes() -> Vec<(String, Palette)> {
        list_themes()
            .into_iter()
            .map(|info| {
                let theme = crate::theme::load_theme(
                    &crate::ThemeSource::BuiltIn(info.name.to_string()),
                    &mut crate::warnings::WarningCollector::new(),
                )
                .expect("built-in theme loads");
                (info.name.to_string(), Palette::new(&theme))
            })
            .collect()
    }

    #[test]
    fn every_theme_keeps_highlights_and_headings_readable() {
        for (name, p) in palettes() {
            assert!(
                contrast(p.highlight_fg, p.highlight_bg) >= MIN_CONTRAST,
                "{name}: highlight text is illegible"
            );
            for level in 1..=6 {
                assert!(
                    contrast(p.heading(level), p.page) >= MIN_CONTRAST,
                    "{name}: h{level} is illegible"
                );
            }
        }
    }

    #[test]
    fn headings_have_the_color_that_the_theme_gives_them() {
        for (name, levels) in [
            ("sakura", ["#c45c78", "#c45c78"]),
            ("silkcircuit-dawn", ["#b31e7f", "#0a5fd1"]),
            ("silkcircuit-neon", ["#80ffea", "#e135ff"]),
        ] {
            let palettes = palettes();
            let (_, palette) = palettes.iter().find(|(it, _)| it == name).expect(name);
            for (level, color) in (1..).zip(levels) {
                let color = readable(parse_hex(color).expect("a color"), palette.page);
                assert_eq!(palette.heading(level), color, "{name} {level}");
            }
        }
        // Black on white has no color to give, and the headings still stand out.
        let palettes = palettes();
        let (_, palette) = palettes
            .iter()
            .find(|(it, _)| it == "newspaper")
            .expect("it");
        assert!(distance(palette.heading(2), palette.text) > DISTINCT);
    }

    #[test]
    fn code_panels_are_visible_on_every_theme() {
        for (name, p) in palettes() {
            assert_ne!(p.panel, p.page, "{name}: code panel vanishes into the page");
        }
    }

    #[test]
    fn mix_hits_both_ends() {
        let (a, b) = (Rgb(0, 10, 20), Rgb(200, 100, 0));
        assert_eq!(mix(a, b, 0.0), a);
        assert_eq!(mix(a, b, 1.0), b);
    }
}
