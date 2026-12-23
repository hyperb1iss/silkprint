//! Serialize laid-out lines to ANSI for one-shot output.
//!
//! Colors degrade truecolor → 256 → 16 → none, and links become OSC 8
//! hyperlinks when stdout is a terminal. All layout happens in
//! [`compose`](super::compose); this module only writes escapes.

use std::fmt::Write as _;

use crate::theme::ResolvedTheme;

use super::caps::{Capabilities, ColorTier};
use super::compose::{ComposeOptions, compose};
use super::glyphs::Glyphs;
use super::layout::sanitize;
use super::lines::{LaidOut, Run};
use super::model::{LinkTarget, RenderedDoc, Rgb};
use super::style::Style;

/// Render a document to a styled ANSI string (terminating newline included).
pub fn render(
    doc: &RenderedDoc,
    theme: &ResolvedTheme,
    caps: &Capabilities,
    glyphs: Glyphs,
) -> String {
    let options = ComposeOptions::one_shot(usize::from(caps.width), caps.color, glyphs);
    serialize(&compose(doc, theme, &options), &doc.links, caps)
}

/// Write already laid-out lines as ANSI.
pub fn serialize(laid_out: &LaidOut, links: &[LinkTarget], caps: &Capabilities) -> String {
    let mut out = String::new();
    for line in &laid_out.lines {
        // Trailing blanks without a fill are invisible, so leave them out.
        let mut runs = line.runs.as_slice();
        while let Some((last, rest)) = runs.split_last() {
            if shows_blanks(last, caps) || !last.text.trim_end().is_empty() {
                break;
            }
            runs = rest;
        }
        if let Some((last, rest)) = runs.split_last() {
            for run in rest {
                write_run(&mut out, run, &run.text, links, caps);
            }
            let text = if shows_blanks(last, caps) {
                last.text.as_str()
            } else {
                last.text.trim_end()
            };
            write_run(&mut out, last, text, links, caps);
        }
        out.push('\n');
    }
    out
}

/// Whether spaces in this run can be seen.
fn shows_blanks(run: &Run, caps: &Capabilities) -> bool {
    let fill = run.style.bg.is_some() && caps.color != ColorTier::None;
    fill || run.style.underline || run.style.strikethrough
}

fn write_run(out: &mut String, run: &Run, text: &str, links: &[LinkTarget], caps: &Capabilities) {
    let link = run
        .link
        .filter(|_| caps.is_tty)
        .and_then(|id| links.get(id))
        .map(|target| match target {
            LinkTarget::Url(url) => sanitize(url).into_owned(),
            LinkTarget::Anchor(anchor) => format!("#{}", sanitize(anchor)),
        });
    if let Some(url) = &link {
        let _ = write!(out, "\x1b]8;;{url}\x1b\\");
    }
    let open = sgr(run.style, caps.color);
    if open.is_empty() {
        out.push_str(text);
    } else {
        let _ = write!(out, "{open}{text}\x1b[0m");
    }
    if link.is_some() {
        out.push_str("\x1b]8;;\x1b\\");
    }
}

fn sgr(style: Style, tier: ColorTier) -> String {
    let mut params: Vec<String> = [
        (style.bold, "1"),
        (style.dim, "2"),
        (style.italic, "3"),
        (style.underline, "4"),
        (style.strikethrough, "9"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, code)| code.to_string())
    .collect();
    params.extend(style.fg.and_then(|rgb| color_code(38, rgb, tier)));
    params.extend(style.bg.and_then(|rgb| color_code(48, rgb, tier)));
    if params.is_empty() {
        String::new()
    } else {
        format!("\x1b[{}m", params.join(";"))
    }
}

fn color_code(layer: u8, rgb: Rgb, tier: ColorTier) -> Option<String> {
    match tier {
        ColorTier::TrueColor => Some(format!("{layer};2;{};{};{}", rgb.0, rgb.1, rgb.2)),
        ColorTier::Ansi256 => Some(format!("{layer};5;{}", rgb_to_256(rgb))),
        ColorTier::Ansi16 => Some(format!("{layer};5;{}", rgb_to_16(rgb))),
        ColorTier::None => None,
    }
}

// ─── Color quantization for lower tiers ──────────────────────────

/// The closest of the 256 colors: a 6x6x6 cube with uneven steps, and a ramp
/// of grays.
pub(crate) fn rgb_to_256(Rgb(r, g, b): Rgb) -> u8 {
    let step = |c: u8| match c {
        0..48 => 0,
        48..115 => 1,
        _ => (c - 35) / 40,
    };
    let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
    let distance = |to: [u8; 3]| -> u32 {
        [r, g, b]
            .into_iter()
            .zip(to)
            .map(|(a, b)| u32::from(a.abs_diff(b)).pow(2))
            .sum()
    };
    let cube = [r, g, b].map(step);
    let mean = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
    let gray = u8::try_from(mean.saturating_sub(3) / 10).map_or(23, |gray| gray.min(23));
    if distance([8 + 10 * gray; 3]) < distance(cube.map(level)) {
        232 + gray
    } else {
        16 + 36 * cube[0] + 6 * cube[1] + cube[2]
    }
}

pub(crate) fn rgb_to_16(rgb: Rgb) -> u8 {
    let Rgb(r, g, b) = rgb;
    let bright = u16::from(r) + u16::from(g) + u16::from(b) > 384;
    let bit = |c: u8| u8::from(c > 110);
    let base = bit(r) | (bit(g) << 1) | (bit(b) << 2);
    if bright { base + 8 } else { base }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::terminal::caps::{GlyphTier, GraphicsProtocol};

    fn caps(color: ColorTier, is_tty: bool) -> Capabilities {
        Capabilities {
            color,
            glyphs: GlyphTier::Unicode,
            graphics: GraphicsProtocol::None,
            width: 80,
            height: 24,
            is_tty,
            in_tmux: false,
        }
    }

    fn ansi(markdown: &str, color: ColorTier, is_tty: bool) -> String {
        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, markdown);
        let mut warnings = crate::warnings::WarningCollector::new();
        let doc = crate::render::terminal::walk::walk(root, &mut warnings);
        let theme = crate::theme::load_theme(
            &crate::ThemeSource::BuiltIn("silk-dark".to_string()),
            &mut warnings,
        )
        .expect("theme");
        render(
            &doc,
            &theme,
            &caps(color, is_tty),
            Glyphs::new(GlyphTier::Unicode),
        )
    }

    #[test]
    fn no_color_tier_keeps_attributes_but_no_colors() {
        let out = ansi("**bold** `code`", ColorTier::None, false);
        assert!(out.contains("\x1b[1mbold"), "{out:?}");
        assert!(!out.contains("38;") && !out.contains("48;"), "{out:?}");
    }

    #[test]
    fn links_are_osc8_only_on_a_terminal() {
        let markdown = "[docs](https://example.com/a)";
        assert!(
            ansi(markdown, ColorTier::TrueColor, true).contains("\x1b]8;;https://example.com/a")
        );
        assert!(!ansi(markdown, ColorTier::TrueColor, false).contains("\x1b]8;;"));
    }

    #[test]
    fn hostile_text_cannot_smuggle_escapes() {
        let out = ansi("a\u{1b}]52;c;ZXZpbA==\u{7}b", ColorTier::None, false);
        assert!(!out.contains('\u{1b}') && !out.contains('\u{7}'), "{out:?}");
    }

    #[test]
    fn quantizes_grays_onto_the_gray_ramp() {
        assert_eq!(rgb_to_256(Rgb(0, 0, 0)), 16);
        assert_eq!(rgb_to_256(Rgb(255, 255, 255)), 231);
        assert_eq!(rgb_to_256(Rgb(128, 128, 128)), 244);
        // Nearer to the next step of the cube than to the one below.
        assert_eq!(rgb_to_256(Rgb(250, 90, 170)), 16 + 36 * 5 + 6 + 3);
    }
}
