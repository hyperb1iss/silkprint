// ── Native: embed all fonts at compile time ─────────────────────────
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use rust_embed::RustEmbed;

    /// Core bundled fonts for text, code, and math.
    #[derive(RustEmbed)]
    #[folder = "fonts/core/"]
    struct CoreFonts;

    /// Emoji font (Noto Color Emoji) — only bundled for native CLI.
    #[derive(RustEmbed)]
    #[folder = "fonts/emoji/"]
    struct EmojiFonts;

    pub fn load_bundled_fonts() -> Vec<Vec<u8>> {
        let mut fonts = Vec::new();
        for filename in CoreFonts::iter() {
            if let Some(file) = CoreFonts::get(&filename) {
                fonts.push(file.data.to_vec());
            }
        }
        for filename in EmojiFonts::iter() {
            if let Some(file) = EmojiFonts::get(&filename) {
                fonts.push(file.data.to_vec());
            }
        }
        fonts
    }

    /// The bundled face of `family` closest to `weight`, upright.
    #[cfg(feature = "terminal")]
    pub fn bundled_face(family: &str, weight: u16) -> Option<Vec<u8>> {
        let prefix = format!("{}-", family.replace(' ', ""));
        let weight_of = |name: &str| match name {
            "Regular" => Some(400_u16),
            "Medium" => Some(500),
            "SemiBold" => Some(600),
            "Bold" => Some(700),
            _ => None,
        };
        let (_, path) = CoreFonts::iter()
            .filter_map(|path| {
                let file = path.rsplit('/').next()?.strip_suffix(".ttf")?;
                let found = weight_of(file.strip_prefix(&prefix)?)?;
                Some((found.abs_diff(weight), path.clone()))
            })
            .min()?;
        CoreFonts::get(&path).map(|file| file.data.into_owned())
    }
}

// ── WASM: fonts loaded externally via register_font() ───────────────
#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::RefCell;

    thread_local! {
        static EXTERNAL_FONTS: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    }

    /// Register a font loaded from JS. Called once per font file before rendering.
    pub fn add_external_font(data: Vec<u8>) {
        EXTERNAL_FONTS.with(|fonts| {
            let mut fonts = fonts.borrow_mut();
            if fonts.iter().all(|existing| existing != &data) {
                fonts.push(data);
            }
        });
    }

    /// Clear all externally registered fonts.
    pub fn clear_external_fonts() {
        EXTERNAL_FONTS.with(|fonts| fonts.borrow_mut().clear());
    }

    /// Clone all externally registered fonts into the Typst font pool.
    pub fn load_bundled_fonts() -> Vec<Vec<u8>> {
        EXTERNAL_FONTS.with(|fonts| {
            let stored = fonts.borrow();
            stored.clone()
        })
    }
}

// ── Re-exports ──────────────────────────────────────────────────────

#[cfg(not(target_arch = "wasm32"))]
pub use native::load_bundled_fonts;

#[cfg(all(feature = "terminal", not(target_arch = "wasm32")))]
pub use native::bundled_face;

#[cfg(target_arch = "wasm32")]
pub use wasm::load_bundled_fonts;

/// Register a font loaded externally (WASM only — no-op on native).
#[cfg(target_arch = "wasm32")]
pub use wasm::add_external_font;

/// Clear previously registered fonts (WASM only — no-op on native).
#[cfg(target_arch = "wasm32")]
pub use wasm::clear_external_fonts;

/// No-op on native — fonts are embedded at compile time.
#[cfg(not(target_arch = "wasm32"))]
pub fn add_external_font(_data: Vec<u8>) {}

/// No-op on native — fonts are embedded at compile time.
#[cfg(not(target_arch = "wasm32"))]
pub fn clear_external_fonts() {}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use typst::foundations::Bytes;
    use typst::text::{Font, FontStyle, FontWeight};

    /// Without an italic of its own, a font sets `*emphasis*` upright and
    /// nothing says so.
    #[test]
    fn the_body_font_of_every_theme_has_italics() {
        let fonts: Vec<Font> = super::load_bundled_fonts()
            .into_iter()
            .flat_map(|data| Font::iter(Bytes::new(data)))
            .collect();
        for info in crate::theme::builtin::list_themes() {
            let source = crate::ThemeSource::BuiltIn(info.name.to_string());
            let mut warnings = crate::warnings::WarningCollector::new();
            let theme = crate::theme::load_theme(&source, &mut warnings).expect("theme");
            let family = &theme.tokens.fonts.body;
            for weight in [FontWeight::REGULAR, FontWeight::BOLD] {
                let is_there = fonts.iter().any(|font| {
                    let info = font.info();
                    let variant = info.variant;
                    info.family == *family
                        && variant.style == FontStyle::Italic
                        && variant.weight == weight
                });
                assert!(is_there, "{}: {family} {weight:?}", info.name);
            }
        }
    }
}
