//! Typst compilation engine — World trait implementation and PDF export.
//!
//! A direct `World` trait impl against typst 0.15,
//! giving full control over font loading, file resolution, and compilation
//! without depending on a third-party wrapper.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use typst::diag::{FileError, FileResult, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::layout::{Frame, FrameItem};
use typst::syntax::{FileId, Source, VirtualPath};
use typst::text::{Coverage, Font, FontBook, FontFlags, FontInfo, is_default_ignorable};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_layout::PagedDocument;
use unicode_script::{Script, UnicodeScript};

use crate::PdfOutput;
use crate::error::SilkprintError;
use crate::theme::ResolvedTheme;
use crate::warnings::{SilkprintWarning, WarningCollector};

use super::panics::contain;

/// The virtual path where the tmTheme XML is served to Typst.
///
/// Referenced in the emitted Typst source as:
/// `#set raw(theme: "/__silkprint_theme.tmTheme")`
const TMTHEME_VPATH: &str = "/__silkprint_theme.tmTheme";

/// Files the compiler may read, keyed by rooted virtual path.
type Files = HashMap<String, Bytes>;

/// The fonts one render draws on, shared by all of its compiles.
#[derive(Clone)]
pub struct Fonts(Arc<FontSet>);

struct FontSet {
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
}

impl Fonts {
    /// Load the bundled fonts and every font file in `font_dirs`.
    pub fn load(font_dirs: &[PathBuf]) -> Self {
        let fonts: Vec<Font> = load_font_data(font_dirs)
            .into_iter()
            .flat_map(|data| Font::iter(Bytes::new(data)))
            .collect();
        tracing::debug!(font_count = fonts.len(), "loaded fonts");
        Self::from_fonts(fonts)
    }

    fn from_fonts(fonts: Vec<Font>) -> Self {
        let infos = fonts.iter().map(|font| info_among(font.info(), &fonts));
        Self(Arc::new(FontSet {
            book: LazyHash::new(FontBook::from_infos(infos)),
            fonts,
        }))
    }

    /// What Typst calls the family of this name, after a look at the fonts of
    /// this computer if it has to be. "Lato Light" is one of "Lato" to it.
    pub(crate) fn add_family(&mut self, name: &str) -> Option<String> {
        let find = |fonts: &Self| {
            let mut fonts = fonts.0.fonts.iter();
            let font = fonts.find(|font| is_called(font, name))?;
            Some(font.info().family.clone())
        };
        #[cfg(not(target_arch = "wasm32"))]
        if find(self).is_none() {
            let found = crate::fonts::installed::files_of(name)
                .into_iter()
                .flat_map(|data| Font::iter(Bytes::new(data)))
                .filter(|font| is_called(font, name));
            *self = Self::from_fonts(self.0.fonts.iter().cloned().chain(found).collect());
        }
        find(self)
    }

    /// These fonts, and with them those of this computer that have the letters
    /// of `texts` which these lack. Everything else looks the same everywhere.
    pub(crate) fn with_letters_of<'a>(
        &self,
        texts: impl IntoIterator<Item = &'a str>,
        language: Option<&str>,
    ) -> Self {
        let letters = self.letters_without(texts, |info, letter| {
            !info.flags.contains(FontFlags::MATH) || is_in_formulas(letter)
        });
        if letters.is_empty() {
            return self.clone();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let found = crate::fonts::installed::faces_with(&letters, language);
            let found = found
                .into_iter()
                .filter_map(|(data, index)| Font::new(Bytes::new(data), index));
            Self::from_fonts(self.0.fonts.iter().cloned().chain(found).collect())
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = language;
            self.clone()
        }
    }

    /// The letters of `texts` that no font has.
    pub(crate) fn missing_letters<'a>(
        &self,
        texts: impl IntoIterator<Item = &'a str>,
    ) -> BTreeSet<char> {
        self.letters_without(texts, |_, _| true)
    }

    /// The letters of `texts` that no font has, of those that `counts` for the
    /// letter.
    fn letters_without<'a>(
        &self,
        texts: impl IntoIterator<Item = &'a str>,
        counts: impl Fn(&FontInfo, char) -> bool,
    ) -> BTreeSet<char> {
        let mut letters: BTreeSet<char> = texts
            .into_iter()
            .flat_map(str::chars)
            .filter(|letter| !letter.is_ascii() && is_drawn(*letter))
            .collect();
        letters.retain(|letter| {
            let has = |info: &FontInfo| {
                info.coverage.contains(u32::from(*letter)) && counts(info, *letter)
            };
            !self.0.fonts.iter().map(Font::info).any(has)
        });
        letters
    }

    /// Whether there is nothing to draw text with, as in a WASM host that has
    /// not registered its fonts yet.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.fonts.is_empty()
    }
}

/// Typst leaves out of a name what tells the fonts of a family apart, so this
/// looks at the names in the font as well.
fn is_called(font: &Font, name: &str) -> bool {
    use ttf_parser::name_id::{FAMILY, TYPOGRAPHIC_FAMILY};
    if font.info().family.eq_ignore_ascii_case(name) {
        return true;
    }
    ttf_parser::Face::parse(font.data(), font.index()).is_ok_and(|face| {
        face.names().into_iter().any(|known| {
            matches!(known.name_id, FAMILY | TYPOGRAPHIC_FAMILY)
                && known
                    .to_string()
                    .is_some_and(|known| known.eq_ignore_ascii_case(name))
        })
    })
}

/// What Typst should know of a font in this company.
///
/// It may take any font that has a letter. Those for formulas have some of
/// Arabic and Hindi as symbols, which don't join into words, so they leave
/// them to the others.
fn info_among(info: &FontInfo, fonts: &[Font]) -> FontInfo {
    let mut info = info.clone();
    if info.flags.contains(FontFlags::MATH) {
        let others = fonts.iter().map(Font::info);
        let others: Vec<_> = others
            .filter(|other| !other.flags.contains(FontFlags::MATH))
            .collect();
        let keeps = |letter: &u32| {
            char::from_u32(*letter).is_none_or(is_in_formulas)
                || !others.iter().any(|other| other.coverage.contains(*letter))
        };
        info.coverage = Coverage::from_vec(info.coverage.iter().filter(keeps).collect());
    }
    info
}

/// Whether fonts for formulas have this letter for formulas.
pub(crate) fn is_in_formulas(letter: char) -> bool {
    matches!(
        letter.script(),
        Script::Common | Script::Inherited | Script::Latin | Script::Greek | Script::Unknown
    )
}

fn is_drawn(letter: char) -> bool {
    !letter.is_whitespace() && !letter.is_control() && !is_default_ignorable(letter)
}

/// The SVG files among those of a document.
pub(crate) fn drawings<'a>(
    files: impl IntoIterator<Item = &'a HashMap<String, Vec<u8>>>,
) -> impl Iterator<Item = &'a str> {
    files
        .into_iter()
        .flatten()
        .filter(|(path, _)| Path::new(path).extension().is_some_and(|ext| ext == "svg"))
        .filter_map(|(_, data)| std::str::from_utf8(data).ok())
}

/// The letters that came out as boxes on a page.
fn boxes(frame: &Frame, out: &mut BTreeSet<char>) {
    for (_, item) in frame.items() {
        match item {
            FrameItem::Group(group) => boxes(&group.frame, out),
            FrameItem::Text(text) => {
                let missing = text.glyphs.iter().filter(|glyph| glyph.id == 0);
                let letters = missing.filter_map(|glyph| text.text.get(glyph.range()));
                out.extend(letters.flat_map(str::chars).filter(|it| is_drawn(*it)));
            }
            _ => {}
        }
    }
}

/// Typst world implementation for `SilkPrint`.
///
/// Provides the compiler with everything it needs: standard library, fonts,
/// the main source, and the files the pipeline registered. Document text ends
/// up in that source, so nothing here ever looks at the disk: a path that was
/// not registered does not exist.
pub(crate) struct SilkWorld {
    fonts: Fonts,
    main_source: Source,
    files: Files,
}

impl SilkWorld {
    fn new(typst_source: &str, fonts: Fonts, files: Files) -> Self {
        Self {
            fonts,
            // Detached: no package, virtual path "main.typ"
            main_source: Source::detached(typst_source),
            files,
        }
    }
}

impl World for SilkWorld {
    fn library(&self) -> &LazyHash<Library> {
        static LIBRARY: LazyLock<LazyHash<Library>> =
            LazyLock::new(|| LazyHash::new(Library::default()));
        &LIBRARY
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.fonts.0.book
    }

    fn main(&self) -> FileId {
        self.main_source.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main_source.id() {
            Ok(self.main_source.clone())
        } else {
            Err(not_found(id.vpath()))
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        let vpath = id.vpath();
        self.files
            .get(vpath.get_with_slash())
            .cloned()
            .ok_or_else(|| not_found(vpath))
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.0.fonts.get(index).cloned()
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        // SystemTime::now() panics on wasm32-unknown-unknown — return None gracefully.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = offset;
            None
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let now = std::time::SystemTime::now();
            let secs = now.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            let offset_secs = offset.map_or(0, |offset| whole_seconds(&offset));
            let adjusted = i64::try_from(secs).ok()?.checked_add(offset_secs)?;
            let (year, month, day, hour, minute, second) = unix_to_ymd_hms(adjusted);
            Datetime::from_ymd_hms(year, month, day, hour, minute, second)
        }
    }
}

fn not_found(vpath: &VirtualPath) -> FileError {
    FileError::NotFound(PathBuf::from(vpath.get_with_slash()))
}

#[cfg(not(target_arch = "wasm32"))]
fn whole_seconds(duration: &Duration) -> i64 {
    let [weeks, days, hours, minutes, seconds] = duration.decompose();
    (((weeks * 7 + days) * 24 + hours) * 60 + minutes) * 60 + seconds
}

/// Convert a Unix timestamp (seconds since epoch) to (year, month, day, hour, minute, second).
///
/// Civil-time algorithm from Howard Hinnant's date library — handles all valid
/// Unix timestamps without external dependencies.
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions
)]
fn unix_to_ymd_hms(secs: i64) -> (i32, u8, u8, u8, u8, u8) {
    let day_secs = secs.rem_euclid(86400);
    let hour = (day_secs / 3600) as u8;
    let minute = ((day_secs % 3600) / 60) as u8;
    let second = (day_secs % 60) as u8;

    // Days since epoch (civil day number from 1970-01-01)
    let mut days = secs.div_euclid(86400);

    // Shift epoch from 1970-01-01 to 0000-03-01 for easier calendar math
    days += 719_468;

    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097); // day of era [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of year [0, 365]
    let mp = (5 * doy + 2) / 153; // month in [0, 11] starting from March
    let d = doy - (153 * mp + 2) / 5 + 1; // day [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // month [1, 12]
    let year = if m <= 2 { y + 1 } else { y };

    (year as i32, m as u8, d as u8, hour, minute, second)
}

/// A world for a snippet that needs no files.
#[cfg(feature = "terminal")]
pub(crate) fn snippet_world(
    typst_source: &str,
    theme: &ResolvedTheme,
    font_dirs: &[PathBuf],
) -> Result<SilkWorld, SilkprintError> {
    let none = HashMap::new();
    let fonts = Fonts::load(font_dirs).with_letters_of([typst_source], None);
    document_world(typst_source, theme, &fonts, &none, &none)
}

fn document_world(
    typst_source: &str,
    theme: &ResolvedTheme,
    fonts: &Fonts,
    mermaid_svgs: &HashMap<String, Vec<u8>>,
    images: &HashMap<String, Vec<u8>>,
) -> Result<SilkWorld, SilkprintError> {
    if fonts.is_empty() {
        return Err(SilkprintError::RenderFailed {
            details: "no fonts registered for the WASM renderer".to_string(),
            hint: "Call register_font(...) for the active theme fonts before rendering. Built-in themes expect Inter, Source Serif 4, and JetBrains Mono.".to_string(),
        });
    }
    let mut files: Files = images
        .iter()
        .chain(mermaid_svgs)
        .map(|(path, data)| (path.clone(), Bytes::new(data.clone())))
        .collect();
    files.insert(
        TMTHEME_VPATH.to_string(),
        Bytes::from_string(theme.tmtheme_xml.clone()),
    );
    Ok(SilkWorld::new(typst_source, fonts.clone(), files))
}

/// Compile a snippet on its own, and say why if Typst won't have it.
///
/// Typst gives up on a whole document over one element it can't handle, so
/// anything that might be one is tried here first.
pub(crate) fn check_snippet(
    markup: &str,
    fonts: &Fonts,
    file: Option<(&str, &[u8])>,
) -> Result<(), String> {
    let files = file
        .into_iter()
        .map(|(path, data)| (path.to_string(), Bytes::new(data.to_vec())))
        .collect();
    let world = SilkWorld::new(markup, fonts.clone(), files);
    let reason = |errors: &[SourceDiagnostic]| {
        errors.first().map_or_else(
            || "Typst could not compile it".to_string(),
            |error| error.message.to_string(),
        )
    };
    let document = typst::compile::<PagedDocument>(&world)
        .output
        .map_err(|errors| reason(&errors))?;

    // Photos have been decoded by now. A drawing can have pictures of its own,
    // which nobody opens before the PDF is written.
    let is_photo = |path: &str| matches!(path.rsplit('.').next(), Some("png" | "jpg"));
    if file.is_none_or(|(path, _)| is_photo(path)) {
        return Ok(());
    }
    let options = typst_pdf::PdfOptions {
        tagged: false,
        ..Default::default()
    };
    contain(|| typst_pdf::pdf(&document, &options))
        .ok_or("it can't be put in a PDF")?
        .map(|_| ())
        .map_err(|errors| reason(&errors))
}

pub(crate) fn compile_paged(world: &SilkWorld) -> Result<PagedDocument, SilkprintError> {
    let result = typst::compile::<PagedDocument>(world);
    for diag in &result.warnings {
        let msg = diag.message.to_string();
        if msg.contains("unknown font family") {
            tracing::debug!(message = %msg, "Typst font fallback miss (expected)");
        } else {
            tracing::warn!(message = %msg, severity = ?diag.severity, "Typst compilation warning");
        }
    }

    result.output.map_err(|diagnostics| {
        let messages: Vec<String> = diagnostics
            .iter()
            .map(|d| {
                use std::fmt::Write;
                let mut msg = d.message.to_string();
                for hint in &d.hints {
                    let _ = write!(msg, "\n  hint: {}", hint.v);
                }
                msg
            })
            .collect();

        tracing::debug!(?messages, "Typst compilation failed");
        SilkprintError::TypstCompilation {
            diagnostics: messages,
        }
    })
}

fn load_font_data(font_dirs: &[PathBuf]) -> Vec<Vec<u8>> {
    #[allow(unused_mut)]
    let mut font_data = crate::fonts::load_bundled_fonts();
    tracing::debug!(font_files = font_data.len(), "loaded bundled font files");

    #[cfg(not(target_arch = "wasm32"))]
    for dir in font_dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| {
                    let e = ext.to_ascii_lowercase();
                    e == "ttf" || e == "otf" || e == "ttc" || e == "otc"
                }) && let Ok(data) = std::fs::read(&path)
                {
                    tracing::debug!(path = %path.display(), "loaded user font");
                    font_data.push(data);
                }
            }
        } else {
            tracing::warn!(dir = %dir.display(), "font directory not found");
        }
    }

    #[cfg(target_arch = "wasm32")]
    let _ = font_dirs;

    font_data
}

/// Compile Typst source to PDF bytes.
///
/// `mermaid_svgs` and `images` are the only files the source can refer to,
/// apart from the theme's own. Letters that no font has end up in `warnings`.
#[allow(clippy::implicit_hasher)]
pub fn compile_to_pdf(
    typst_source: &str,
    theme: &ResolvedTheme,
    fonts: &Fonts,
    mermaid_svgs: &HashMap<String, Vec<u8>>,
    images: &HashMap<String, Vec<u8>>,
    warnings: &mut WarningCollector,
) -> Result<PdfOutput, SilkprintError> {
    let world = document_world(typst_source, theme, fonts, mermaid_svgs, images)?;
    let document = compile_paged(&world)?;

    let texts = drawings([images, mermaid_svgs])
        .flat_map(|svg| svg.split('<').filter_map(|part| part.split_once('>')))
        .map(|(_, text)| text);
    let mut missing = fonts.missing_letters(texts);
    for page in document.pages() {
        boxes(&page.frame, &mut missing);
    }
    if let Some(warning) = SilkprintWarning::letters_without_font(&missing) {
        warnings.push(warning);
    }

    // Build PDF options — only set timestamp, everything else default.
    // Title/author come from #set document() in the Typst source, NOT PdfOptions.
    let timestamp = build_utc_timestamp();

    let export = |tagged| {
        let options = typst_pdf::PdfOptions {
            timestamp,
            tagged,
            ..Default::default()
        };
        typst_pdf::pdf(&document, &options)
    };

    // Typst describes the structure of the document to screen readers, and
    // fails or panics when things inside a link are nested in ways it didn't
    // expect. The pages themselves are fine.
    let tagged = contain(|| export(true)).and_then(Result::ok);
    let bytes = tagged.map_or_else(
        || {
            tracing::warn!("PDF can't be tagged, so screen readers will only find its text");
            export(false)
        },
        Ok,
    );
    let bytes = bytes.map_err(|diagnostics| {
        let messages: Vec<String> = diagnostics.iter().map(|d| d.message.to_string()).collect();

        tracing::debug!(?messages, "PDF export failed");

        SilkprintError::TypstCompilation {
            diagnostics: messages,
        }
    })?;

    let page_count = document.pages().len();
    tracing::info!(bytes = bytes.len(), page_count, "PDF export complete");

    Ok(PdfOutput { bytes, page_count })
}

/// Build a UTC timestamp for PDF metadata from the current system time.
///
/// Returns `None` on WASM where `SystemTime::now()` is unavailable.
fn build_utc_timestamp() -> Option<typst_pdf::Timestamp> {
    #[cfg(target_arch = "wasm32")]
    {
        None
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let now = std::time::SystemTime::now();
        let secs = now.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        let secs_i64 = i64::try_from(secs).ok()?;
        let (year, month, day, hour, minute, second) = unix_to_ymd_hms(secs_i64);
        let dt = Datetime::from_ymd_hms(year, month, day, hour, minute, second)?;
        Some(typst_pdf::Timestamp::new_utc(dt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every world is built this way, for the PDF and for the terminal
    /// reader's math, so this is what keeps a document from reading files.
    #[test]
    fn only_registered_files_exist() {
        let fonts = Fonts::load(&[]);
        let theme = ResolvedTheme {
            tokens: crate::theme::tokens::ThemeTokens::default(),
            tmtheme_xml: "<plist/>".to_string(),
        };
        let compile = |source: &str| {
            let images = HashMap::from([("/__image_0.txt".to_string(), b"image".to_vec())]);
            let world = document_world(source, &theme, &fonts, &HashMap::new(), &images);
            compile_paged(&world.expect("world")).map(|_| ())
        };

        assert!(compile("#read(\"/__image_0.txt\")").is_ok());
        assert!(compile(&format!("#read(\"{TMTHEME_VPATH}\")")).is_ok());
        for path in ["Cargo.toml", "/Cargo.toml", "src/lib.rs", "main.typ"] {
            assert!(compile(&format!("#read(\"{path}\")")).is_err(), "{path}");
            assert!(
                compile(&format!("$ #read(\"{path}\") $")).is_err(),
                "{path}"
            );
            assert!(
                compile(&format!("$ std.read(\"{path}\") $")).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn fonts_for_formulas_leave_words_to_the_others() {
        let fonts = Fonts::load(&[]);
        let for_formulas = |letter: char| {
            let infos = (0..).map_while(|index| fonts.0.book.info(index));
            let mut infos = infos.filter(|info| info.flags.contains(FontFlags::MATH));
            infos.any(|info| info.coverage.contains(u32::from(letter)))
        };
        assert!("x\u{3b1}\u{2211}\u{1d44e}".chars().all(for_formulas));
        // Cyrillic is in the fonts for text as well, and Hindi isn't.
        assert!(!for_formulas('\u{436}'));
        assert!(for_formulas('\u{915}'));
    }
}
