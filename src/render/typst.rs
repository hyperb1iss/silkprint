//! Typst compilation engine — World trait implementation and PDF export.
//!
//! Implements SPEC Section 10.1: direct `World` trait impl against typst 0.15,
//! giving full control over font loading, file resolution, and compilation
//! without depending on a third-party wrapper.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, Source, VirtualPath};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_layout::PagedDocument;

use crate::PdfOutput;
use crate::error::SilkprintError;
use crate::theme::ResolvedTheme;
use crate::warnings::WarningCollector;

/// The virtual path where the tmTheme XML is served to Typst.
///
/// Referenced in the emitted Typst source as:
/// `#set raw(theme: "/__silkprint_theme.tmTheme")`
const TMTHEME_VPATH: &str = "/__silkprint_theme.tmTheme";

/// Typst world implementation for `SilkPrint`.
///
/// Provides the compiler with everything it needs: standard library, fonts,
/// source files, and file resolution rooted at the input document's directory.
pub(crate) struct SilkWorld {
    library: LazyHash<Library>,
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
    main_source: Source,
    main_id: FileId,
    #[cfg(not(target_arch = "wasm32"))]
    root: PathBuf,
    tmtheme_data: Vec<u8>,
    /// Virtual mermaid SVG files keyed by path (e.g., `/__mermaid_0.svg`).
    mermaid_svgs: HashMap<String, Vec<u8>>,
    /// Virtual remote image files keyed by path (e.g., `/__remote_image_0.png`).
    remote_images: HashMap<String, Vec<u8>>,
}

impl SilkWorld {
    /// Construct a new world from Typst source, font data, theme, and root directory.
    fn new(
        typst_source: &str,
        theme: &ResolvedTheme,
        #[cfg(not(target_arch = "wasm32"))] root_dir: &Path,
        #[cfg(target_arch = "wasm32")] _root_dir: &Path,
        font_data: Vec<Vec<u8>>,
        mermaid_svgs: HashMap<String, Vec<u8>>,
        remote_images: HashMap<String, Vec<u8>>,
    ) -> Self {
        // Build the main source — detached (no package, virtual path "main.typ")
        let main_source = Source::detached(typst_source);
        let main_id = main_source.id();

        // Build the font book and font collection from raw font bytes
        let mut book = FontBook::new();
        let mut fonts = Vec::new();

        for data in font_data {
            let bytes = Bytes::new(data);
            for font in Font::iter(bytes) {
                book.push(font.info().clone());
                fonts.push(font);
            }
        }

        tracing::debug!(font_count = fonts.len(), "loaded fonts into SilkWorld");

        Self {
            library: LazyHash::new(Library::default()),
            book: LazyHash::new(book),
            fonts,
            main_source,
            main_id,
            #[cfg(not(target_arch = "wasm32"))]
            root: root_dir.to_path_buf(),
            tmtheme_data: theme.tmtheme_xml.as_bytes().to_vec(),
            mermaid_svgs,
            remote_images,
        }
    }
}

impl World for SilkWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.book
    }

    fn main(&self) -> FileId {
        self.main_id
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main_id {
            Ok(self.main_source.clone())
        } else {
            Err(not_found(id.vpath()))
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        let vpath = id.vpath();
        let path_str = vpath.get_with_slash();

        // Serve the virtual tmTheme file for syntax highlighting
        if path_str == TMTHEME_VPATH {
            return Ok(Bytes::new(self.tmtheme_data.clone()));
        }

        // Serve virtual mermaid SVG files
        if path_str.starts_with(super::mermaid::MERMAID_VPATH_PREFIX) {
            return self
                .mermaid_svgs
                .get(path_str)
                .map(|svg| Bytes::new(svg.clone()))
                .ok_or_else(|| not_found(vpath));
        }

        if path_str.starts_with(super::image::REMOTE_IMAGE_VPATH_PREFIX) {
            return self
                .remote_images
                .get(path_str)
                .map(|image| Bytes::new(image.clone()))
                .ok_or_else(|| not_found(vpath));
        }

        // Resolve relative to the document root directory (input file's parent).
        // On WASM there is no local filesystem, so non-virtual files are not found.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let resolved = vpath.realize(&self.root)?;
            let data =
                std::fs::read(&resolved).map_err(|err| FileError::from_io(err, &resolved))?;

            Ok(Bytes::new(data))
        }

        #[cfg(target_arch = "wasm32")]
        Err(not_found(vpath))
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.get(index).cloned()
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

#[allow(clippy::implicit_hasher)]
#[cfg_attr(not(target_arch = "wasm32"), allow(clippy::unnecessary_wraps))]
pub(crate) fn build_world(
    typst_source: &str,
    theme: &ResolvedTheme,
    root_dir: &Path,
    font_dirs: &[PathBuf],
    mermaid_svgs: &HashMap<String, Vec<u8>>,
    remote_images: &HashMap<String, Vec<u8>>,
) -> Result<SilkWorld, SilkprintError> {
    let font_data = load_font_data(font_dirs);
    #[cfg(target_arch = "wasm32")]
    if font_data.is_empty() {
        return Err(SilkprintError::RenderFailed {
            details: "no fonts registered for the WASM renderer".to_string(),
            hint: "Call register_font(...) for the active theme fonts before rendering. Built-in themes expect Inter, Source Serif 4, and JetBrains Mono.".to_string(),
        });
    }
    Ok(SilkWorld::new(
        typst_source,
        theme,
        root_dir,
        font_data,
        mermaid_svgs.clone(),
        remote_images.clone(),
    ))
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

        tracing::error!(count = messages.len(), "Typst compilation failed");
        for msg in &messages {
            tracing::error!("{msg}");
        }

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

#[allow(clippy::implicit_hasher)]
/// Compile Typst source to PDF bytes.
///
/// This is the main entry point for Wave 3F. It:
/// 1. Loads bundled fonts
/// 2. Constructs a `SilkWorld` with all resources
/// 3. Compiles the Typst source to a paged document
/// 4. Exports the document to PDF bytes
pub fn compile_to_pdf(
    typst_source: &str,
    theme: &ResolvedTheme,
    root_dir: &Path,
    font_dirs: &[PathBuf],
    mermaid_svgs: &HashMap<String, Vec<u8>>,
    remote_images: &HashMap<String, Vec<u8>>,
    _warnings: &mut WarningCollector,
) -> Result<PdfOutput, SilkprintError> {
    let world = build_world(
        typst_source,
        theme,
        root_dir,
        font_dirs,
        mermaid_svgs,
        remote_images,
    )?;
    let document = compile_paged(&world)?;

    // Build PDF options — only set timestamp, everything else default.
    // Title/author come from #set document() in the Typst source, NOT PdfOptions.
    let timestamp = build_utc_timestamp();

    let pdf_options = typst_pdf::PdfOptions {
        timestamp,
        ..Default::default()
    };

    // Export to PDF
    let bytes = typst_pdf::pdf(&document, &pdf_options).map_err(|diagnostics| {
        let messages: Vec<String> = diagnostics.iter().map(|d| d.message.to_string()).collect();

        tracing::error!(count = messages.len(), "PDF export failed");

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
