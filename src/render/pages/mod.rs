//! Reads PDFs: page images, positioned text, search, navigation, and reflow to
//! Markdown.
//!
//! [`PagedDocument`] is the whole interface. It knows nothing about terminals
//! and can be shared freely between threads. All coordinates are points (1/72
//! inch) from the top-left corner of the page, after rotation and cropping.
//!
//! PDFs are untrusted. Interpretation happens on worker threads that survive
//! panics and are abandoned when they run too long, and pages with absurdly
//! large images are refused up front. What cannot be bounded from here is the
//! memory a compressed stream takes to unpack: the decoder has no limit, so a
//! decompression bomb has to be stopped from outside the process.

mod figures;
#[cfg(test)]
pub(crate) mod fixtures;
mod geometry;
mod guard;
mod layout;
mod prose;
mod raster;
mod reflow;
mod scan;
mod structure;
#[cfg(test)]
mod tests;
mod text;
mod worker;

use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};
use std::thread;

use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use image::RgbaImage;

use crate::error::SilkprintError;

pub use geometry::{Point, Rect};
pub use raster::{Highlight, PageStyle, Paper};
pub use reflow::{Figure, Reflowed};
pub use structure::{Link, LinkTarget, OutlineEntry};
pub use text::{Line, Match, PageText, Selection, Word};
pub use worker::shield_panic_hook;

use guard::Refusal;
use scan::ImageArea;
use structure::Destinations;
use worker::{Failure, Pool};

/// Characters of page text kept in memory, about 150 MB worth. Three thousand
/// dense pages fit; beyond that the least recently used are scanned again.
const TEXT_BUDGET: usize = 8_000_000;

/// Whether `bytes` begin the way a PDF does.
pub fn is_pdf(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"%PDF-")
}

/// Whether a file is named like a PDF.
pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

/// An open PDF. Clones share everything, caches included.
#[derive(Clone)]
pub struct PagedDocument(Arc<Inner>);

impl fmt::Debug for PagedDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PagedDocument")
            .field("title", &self.0.title)
            .field("pages", &self.page_count())
            .finish_non_exhaustive()
    }
}

struct Inner {
    pool: Pool,
    sizes: Vec<(f32, f32)>,
    title: Option<String>,
    author: Option<String>,
    destinations: OnceLock<Arc<Destinations>>,
    outline: OnceLock<Vec<OutlineEntry>>,
    links: Vec<OnceLock<Arc<[Link]>>>,
    /// Pages that could not be drawn, and why.
    undrawable: Vec<Mutex<Option<Failure>>>,
    contents: Mutex<ContentCache>,
}

/// What a scan found out about a page.
struct Contents {
    text: Arc<PageText>,
    figures: Vec<Rect>,
    images: Vec<ImageArea>,
    refusal: Option<Refusal>,
}

impl PagedDocument {
    /// Opens a PDF held in memory. The bytes are shared, not copied, so asking
    /// again with a password after [`SilkprintError::PdfPasswordRequired`]
    /// costs nothing but an `Arc` clone.
    pub fn open(
        bytes: impl Into<Arc<Vec<u8>>>,
        password: Option<&str>,
    ) -> Result<Self, SilkprintError> {
        static SHIELD: Once = Once::new();
        SHIELD.call_once(shield_panic_hook);

        let bytes = bytes.into();
        let has_password = password.is_some();
        let password = password.unwrap_or_default().to_owned();
        let damaged = |details: &str| SilkprintError::PdfDamaged {
            details: details.to_owned(),
        };

        let opened = worker::run_once(guard::OPEN_LIMIT, move || {
            Pdf::new_with_password(bytes, &password).map(|pdf| {
                let sizes: Vec<(f32, f32)> = pdf.pages().iter().map(geometry::page_size).collect();
                let text = |bytes: &Option<Box<[u8]>>| {
                    bytes
                        .as_deref()
                        .map(structure::decode_text)
                        .filter(|text| !text.is_empty())
                };
                let title = text(&pdf.metadata().title);
                let author = text(&pdf.metadata().author);
                (pdf, sizes, title, author)
            })
        });
        let (pdf, sizes, title, author) = match opened {
            Ok(Ok(parts)) => parts,
            Ok(Err(LoadPdfError::Invalid)) => {
                return Err(damaged("It has no readable document structure"));
            }
            Ok(Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected))) => {
                return Err(if has_password {
                    SilkprintError::PdfPasswordIncorrect
                } else {
                    SilkprintError::PdfPasswordRequired
                });
            }
            Ok(Err(LoadPdfError::Decryption(_))) => return Err(SilkprintError::PdfEncryption),
            Err(Failure::TimedOut) => return Err(damaged("It took too long to open")),
            Err(Failure::Panicked | Failure::Unresponsive) => {
                return Err(damaged("Its structure could not be parsed"));
            }
        };
        if sizes.is_empty() {
            return Err(damaged("It has no pages"));
        }

        Ok(Self(Arc::new(Inner {
            pool: Pool::new(Arc::new(pdf)),
            title,
            author,
            destinations: OnceLock::new(),
            outline: OnceLock::new(),
            links: sizes.iter().map(|_| OnceLock::new()).collect(),
            undrawable: sizes.iter().map(|_| Mutex::default()).collect(),
            contents: Mutex::default(),
            sizes,
        })))
    }

    /// Opens a file if it is a PDF: going by its name, or else by how it
    /// starts.
    pub fn read(path: &Path, password: Option<&str>) -> Result<Option<Self>, SilkprintError> {
        let unreadable = |source| SilkprintError::InputRead {
            path: path.display().to_string(),
            source,
        };
        let mut file = File::open(path).map_err(unreadable)?;
        let mut bytes = Vec::new();
        file.by_ref()
            .take(64)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        if !is_pdf_path(path) && !is_pdf(&bytes) {
            return Ok(None);
        }
        file.read_to_end(&mut bytes).map_err(unreadable)?;
        Self::open(bytes, password).map(Some)
    }

    /// At least 1.
    pub fn page_count(&self) -> usize {
        self.0.sizes.len()
    }

    /// Width and height in points; zero for a page that does not exist.
    pub fn page_size(&self, page: usize) -> (f32, f32) {
        self.0.sizes.get(page).copied().unwrap_or_default()
    }

    pub fn title(&self) -> Option<&str> {
        self.0.title.as_deref()
    }

    pub fn author(&self) -> Option<&str> {
        self.0.author.as_deref()
    }

    /// The table of contents, in document order.
    pub fn outline(&self) -> &[OutlineEntry] {
        remember(&self.0.outline, "the outline", || {
            let destinations = self.destinations()?;
            self.0.pool.run(guard::PAGE_LIMIT, move |engine| {
                structure::outline(engine.pdf, &destinations)
            })
        })
        .map_or(&[], Vec::as_slice)
    }

    /// Clickable areas on a page. A link that wraps has one entry per line.
    pub fn links(&self, page: usize) -> Arc<[Link]> {
        let Some(slot) = self.0.links.get(page) else {
            return Arc::default();
        };
        remember(slot, "links", || {
            let destinations = self.destinations()?;
            let links = self.0.pool.run(guard::PAGE_LIMIT, move |engine| {
                engine
                    .pdf
                    .pages()
                    .get(page)
                    .map(|raw| structure::links(engine.pdf, raw, &destinations))
                    .unwrap_or_default()
            })?;
            Ok(links.into())
        })
        .cloned()
        .unwrap_or_default()
    }

    /// The words on a page. Empty for scans without a text layer, and for
    /// pages too broken to read.
    pub fn text(&self, page: usize) -> Arc<PageText> {
        self.contents(page).map_or_else(
            |error| {
                tracing::warn!(%error, "could not read page text");
                Arc::default()
            },
            |contents| Arc::clone(&contents.text),
        )
    }

    /// Draws a page `width_px` wide, with the height following from the page's
    /// proportions. Requests past 16,384 pixels a side or 64 megapixels are
    /// scaled down to fit.
    pub fn render(
        &self,
        page: usize,
        width_px: u32,
        style: &PageStyle,
    ) -> Result<RgbaImage, SilkprintError> {
        let contents = self.contents(page)?;
        if let Some(Refusal(reason)) = &contents.refusal {
            return Err(page_error(page, format!("it contains {reason}")));
        }
        let page_size = self.page_size(page);
        let size = raster::raster_size(page_size, width_px);
        let mut image = self
            .draw(page, size)
            .map_err(|failure| page_failure(page, failure))?
            .ok_or_else(|| page_error(page, "it has no drawable area".to_owned()))?;
        raster::dress(&mut image, style, &contents.images, page_size.0);
        Ok(image)
    }

    /// Draws a figure on its own, `width_px` wide.
    pub fn render_figure(
        &self,
        figure: &Figure,
        width_px: u32,
        paper: Paper,
    ) -> Result<RgbaImage, SilkprintError> {
        let (page_width, _) = self.page_size(figure.page);
        let share = (figure.rect.width() / page_width).max(f32::EPSILON);
        let style = PageStyle {
            paper,
            highlights: Vec::new(),
        };
        let page = self.render(figure.page, raster::enlarged(width_px, share), &style)?;
        Ok(raster::cut(&page, &figure.rect, page_width))
    }

    /// Draws one page, once at a time: a page that never finishes would take a
    /// worker for every size it is asked for.
    fn draw(&self, page: usize, size: (u32, u32)) -> Result<Option<RgbaImage>, Failure> {
        let mut undrawable = match self.0.undrawable.get(page) {
            Some(slot) => slot.lock().unwrap_or_else(PoisonError::into_inner),
            None => return Ok(None),
        };
        if let Some(failure) = *undrawable {
            return Err(failure);
        }
        let drawn = self.0.pool.run(guard::PAGE_LIMIT, move |engine| {
            let raw = engine.pdf.pages().get(page)?;
            raster::draw(engine, raw, size)
        });
        *undrawable = drawn
            .as_ref()
            .err()
            .copied()
            .filter(|failure| failure.is_final());
        drawn
    }

    /// The whole document as Markdown, with headings inferred from type size
    /// and columns, page breaks and running headers resolved. Empty if the
    /// document has no text. Reads every page, so call it off the UI thread.
    ///
    /// Pages too broken to read are left out. It fails only if pages could not
    /// be read for now, because too many workers are held up by others.
    pub fn reflow(&self) -> Result<Reflowed, SilkprintError> {
        let next = AtomicUsize::new(0);
        let pages: Vec<OnceLock<Result<reflow::Page, SilkprintError>>> =
            (0..self.page_count()).map(|_| OnceLock::new()).collect();
        thread::scope(|scope| {
            for _ in 0..self.0.pool.capacity() {
                scope.spawn(|| {
                    loop {
                        let page = next.fetch_add(1, Ordering::Relaxed);
                        let Some(slot) = pages.get(page) else {
                            break;
                        };
                        slot.get_or_init(|| {
                            let contents = self.contents(page)?;
                            let size = self.page_size(page);
                            Ok(reflow::Page::new(&contents.text, size, &contents.figures))
                        });
                    }
                });
            }
        });
        let pages = pages
            .into_iter()
            .filter_map(OnceLock::into_inner)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(reflow::reflow(&pages, self.outline()))
    }

    fn destinations(&self) -> Result<Arc<Destinations>, Failure> {
        remember(&self.0.destinations, "named destinations", || {
            let read = |engine: &worker::Engine<'_>| Destinations::read(engine.pdf);
            self.0.pool.run(guard::PAGE_LIMIT, read).map(Arc::new)
        })
        .cloned()
        .ok_or(Failure::Unresponsive)
    }

    fn contents(&self, page: usize) -> Result<Arc<Contents>, SilkprintError> {
        if page >= self.page_count() {
            return Err(page_error(page, "the document ends before it".to_owned()));
        }
        if let Some(contents) = self.cache(|cache| cache.get(page)) {
            return Ok(contents);
        }
        let scanned = self.0.pool.run(guard::PAGE_LIMIT, move |engine| {
            let raw = engine.pdf.pages().get(page)?;
            let scan = scan::scan_page(engine, raw);
            let text = PageText::new(&layout::arrange(&scan.chars, &scan.faces));
            Some(Contents {
                figures: figures::find(geometry::page_size(raw), &scan.marks, &text),
                text: Arc::new(text),
                images: scan.images,
                refusal: scan.refusal,
            })
        });
        let contents = match scanned {
            Ok(Some(contents)) => contents,
            // A page that broke the scan is remembered as such: trying again
            // would only lose another worker.
            Ok(None) | Err(Failure::Panicked | Failure::TimedOut) => Contents {
                text: Arc::default(),
                figures: Vec::new(),
                images: Vec::new(),
                refusal: Some(Refusal("content too broken to interpret".to_owned())),
            },
            Err(failure @ Failure::Unresponsive) => return Err(page_failure(page, failure)),
        };
        let contents = Arc::new(contents);
        self.cache(|cache| cache.insert(page, Arc::clone(&contents)));
        Ok(contents)
    }

    fn cache<T>(&self, access: impl FnOnce(&mut ContentCache) -> T) -> T {
        access(
            &mut self
                .0
                .contents
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

/// Fills `slot` on first use. What cannot be read stays empty for good, except
/// when no worker was free to try.
fn remember<'a, T: Default>(
    slot: &'a OnceLock<T>,
    what: &str,
    read: impl FnOnce() -> Result<T, Failure>,
) -> Option<&'a T> {
    if let Some(known) = slot.get() {
        return Some(known);
    }
    let value = match read() {
        Ok(value) => value,
        Err(failure) => {
            tracing::warn!(?failure, "could not read {what}");
            if !failure.is_final() {
                return None;
            }
            T::default()
        }
    };
    Some(slot.get_or_init(|| value))
}

fn page_error(page: usize, reason: String) -> SilkprintError {
    SilkprintError::PdfPage {
        page: page.saturating_add(1),
        reason,
    }
}

fn page_failure(page: usize, failure: Failure) -> SilkprintError {
    page_error(
        page,
        match failure {
            Failure::Panicked => "its content is malformed",
            Failure::TimedOut => "it takes too long to draw",
            Failure::Unresponsive => "too many other pages are stuck",
        }
        .to_owned(),
    )
}

/// Page contents, evicted least recently used first once they hold more than
/// [`TEXT_BUDGET`] characters.
#[derive(Default)]
struct ContentCache {
    pages: HashMap<usize, (Arc<Contents>, u64)>,
    chars: usize,
    clock: u64,
}

impl ContentCache {
    fn get(&mut self, page: usize) -> Option<Arc<Contents>> {
        self.clock += 1;
        let (contents, used) = self.pages.get_mut(&page)?;
        *used = self.clock;
        Some(Arc::clone(contents))
    }

    fn insert(&mut self, page: usize, contents: Arc<Contents>) {
        self.clock += 1;
        self.chars += contents.text.len();
        if let Some((replaced, _)) = self.pages.insert(page, (contents, self.clock)) {
            self.chars -= replaced.text.len();
        }
        while self.chars > TEXT_BUDGET && self.pages.len() > 1 {
            let Some(oldest) = self
                .pages
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(page, _)| *page)
            else {
                break;
            };
            if let Some((evicted, _)) = self.pages.remove(&oldest) {
                self.chars -= evicted.text.len();
            }
        }
    }
}
