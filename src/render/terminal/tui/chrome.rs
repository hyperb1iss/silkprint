//! Theme for everything around the document: sidebar, status line, popups.
//!
//! The chrome is an opaline theme derived from the document's own palette, so
//! the two always belong together, for custom themes as much as built-in ones.
//! Drawing code asks for a style by name and never handles raw colors.

use opaline::{OpalineColor, OpalineStyle, Theme};
use ratatui::style::Style;

use crate::render::terminal::model::{AlertKind, Rgb};
use crate::render::terminal::palette::{Palette, mix, readable};

/// Every style name the drawing code uses.
#[cfg(test)]
const STYLES: &[&str] = &[
    "page",
    "panel",
    "panel.text",
    "panel.muted",
    "page.muted",
    "panel.accent",
    "panel.strong",
    "panel.active",
    "panel.cursor",
    "popup",
    "popup.title",
    "popup.text",
    "popup.muted",
    "popup.match",
    "popup.cursor",
    "popup.key",
    "bar.thumb",
    "bar.track",
    "bar.heading",
    "bar.match",
    "match",
    "match.current",
    "selection",
    "hint",
    "hint.typed",
    "link.hover",
    "changed",
    "error",
];

pub(super) struct Chrome {
    theme: Theme,
}

impl Chrome {
    pub(super) fn new(p: &Palette) -> Self {
        let panel = mix(p.page, p.text, 0.045);
        let popup = mix(p.page, p.text, 0.09);
        let cursor = mix(popup, p.accent, 0.22);
        let active = mix(panel, p.accent, 0.14);
        let found = p.alert(AlertKind::Warning);
        let on = |bg: Rgb, fg: Rgb| OpalineStyle::fg(color(readable(fg, bg))).with_bg(color(bg));

        let theme = Theme::builder("silkprint")
            .style("page", on(p.page, p.text))
            .style("page.muted", on(p.page, p.muted))
            .style("panel", on(panel, p.text))
            .style("panel.text", on(panel, mix(p.text, panel, 0.25)))
            .style("panel.muted", on(panel, p.muted))
            .style("panel.accent", on(panel, p.accent))
            .style("panel.strong", on(panel, p.text).bold())
            .style("panel.active", on(active, p.text).bold())
            .style("panel.cursor", on(mix(panel, p.accent, 0.3), p.text).bold())
            .style("popup", on(popup, p.text))
            .style("popup.title", on(popup, p.accent).bold())
            .style("popup.text", on(popup, p.text))
            .style("popup.muted", on(popup, p.muted))
            .style("popup.match", on(popup, p.accent).bold())
            .style("popup.cursor", on(cursor, p.text))
            .style("popup.key", on(popup, p.accent2).bold())
            .style("bar.thumb", on(p.page, mix(p.page, p.accent, 0.7)))
            .style("bar.track", on(p.page, mix(p.page, p.text, 0.12)))
            .style("bar.heading", on(p.page, mix(p.page, p.text, 0.4)))
            .style("bar.match", on(p.page, found))
            .style("match", on(mix(p.page, found, 0.35), p.text))
            .style("match.current", on(found, p.page).bold())
            .style("selection", on(mix(p.page, p.accent, 0.35), p.text))
            .style("hint", on(found, p.page).bold())
            .style("hint.typed", on(mix(found, p.page, 0.5), p.page))
            .style("link.hover", on(mix(p.page, p.accent, 0.18), p.accent))
            .style("changed", on(p.page, p.alert(AlertKind::Tip)))
            .style("error", on(panel, p.alert(AlertKind::Caution)).bold())
            .build();
        Self { theme }
    }

    pub(super) fn style(&self, name: &str) -> Style {
        debug_assert!(self.theme.has_style(name), "no style named {name}");
        Style::from(self.theme.style(name))
    }
}

fn color(rgb: Rgb) -> OpalineColor {
    OpalineColor::from((rgb.0, rgb.1, rgb.2))
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::*;
    use crate::render::terminal::palette::contrast;

    fn chrome(name: &str) -> Chrome {
        Chrome::new(&Palette::new(&super::super::load_theme_or_default(name)))
    }

    #[test]
    fn defines_every_style_the_reader_draws_with() {
        let chrome = chrome("nord");
        for name in STYLES {
            assert!(chrome.theme.has_style(name), "{name} is missing");
        }
    }

    #[test]
    fn follows_the_document_theme_for_every_builtin() {
        for info in crate::theme::builtin::list_themes() {
            let palette = Palette::new(&super::super::load_theme_or_default(info.name));
            let chrome = Chrome::new(&palette);
            for name in STYLES.iter().filter(|name| !name.starts_with("bar.")) {
                let style = chrome.style(name);
                let (Some(Color::Rgb(fr, fg, fb)), Some(Color::Rgb(br, bg, bb))) =
                    (style.fg, style.bg)
                else {
                    panic!("{name} needs both colors");
                };
                assert!(
                    contrast(Rgb(fr, fg, fb), Rgb(br, bg, bb)) >= 3.0,
                    "{}: {name} is hard to read",
                    info.name
                );
            }
        }
    }
}
