//! Rasters: images, diagrams and math in the text flow, and whole pages.
//!
//! Worker threads do the slow parts in two steps. *Loading* turns a source
//! into pixels, whose size layout needs. *Encoding* turns pixels at a cell
//! size into a terminal protocol, once; scrolling afterwards only moves cells.
//! Each frame states what it wants to draw and that replaces the encode queue,
//! so figures that scrolled away are never worked on.
//!
//! Pages are drawn on demand too, since their size is known up front. They are
//! encoded in bands of a few rows: marking a word sends one band to the
//! terminal again, not the page.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use image::{DynamicImage, GenericImageView, Rgba, RgbaImage, imageops};
use ratatui::layout::Size;
use ratatui_image::picker::{Picker, ProtocolType};

use crate::render::assets::Assets;
use crate::render::image::PictureSize;
use crate::render::pages::{
    Figure as PageFigure, Highlight, PageStyle, PagedDocument, Paper, Rect as PageRect,
};
use crate::render::paths::resolve_in_project;
use crate::render::terminal::lines::{FigureSizes, FigureSource};
use crate::render::terminal::model::Rgb;
use crate::render::terminal::palette::{Palette, contrast, luminance};
use crate::theme::ResolvedTheme;

use super::diagrams::{RasterLimits, SVG_LIMITS, mermaid_image, raster_svg};
use super::kitty::Picture;
use super::math::math_image;
use super::titles::{set_title, title_image};

/// Name prefix of the worker threads; the panic hook leaves these alone.
/// The kitty placeholder encoding can address this many rows per image.
const MAX_ROWS: u32 = 297;
/// Bounds on decoding images from untrusted documents.
pub(super) const MAX_IMAGE_DIM: u32 = 8000;
const MAX_IMAGE_ALLOC: u64 = 256 * 1024 * 1024;
/// Memory kept for decoded pixels and for encoded figures. The second stays
/// under the 320 MB kitty and Ghostty give one screen's images, so the
/// terminal never evicts something we still draw.
const PIXEL_BUDGET: u64 = 512 * 1024 * 1024;
const ENCODED_BUDGET: u64 = 192 * 1024 * 1024;

/// Identifies loaded pixels: the source plus everything that shaped them.
pub(super) type FigureKey = u64;

/// One figure at one size, or a band of a page: the unit of encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Slot {
    pub(super) key: FigureKey,
    pub(super) cols: u16,
    pub(super) rows: u16,
    /// What surrounds the figure.
    pub(super) page: Rgb,
    pub(super) part: Part,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Part {
    Whole,
    /// The rows of a page from `row` on, with the marks that hash to `marks`.
    Band {
        row: u16,
        marks: u64,
    },
}

/// A page to draw.
#[derive(Clone)]
pub(super) struct Sheet {
    pub(super) doc: PagedDocument,
    /// Tells `doc` from every other document.
    pub(super) id: u64,
    pub(super) page: usize,
    pub(super) width: u32,
    pub(super) paper: Paper,
}

fn hash_paper(paper: Paper, hasher: &mut impl Hasher) {
    if let Paper::Night {
        background,
        foreground,
    } = paper
    {
        (background.0, foreground.0).hash(hasher);
    }
}

impl Sheet {
    pub(super) fn key(&self) -> FigureKey {
        let mut hasher = DefaultHasher::new();
        (self.id, self.page, self.width).hash(&mut hasher);
        hash_paper(self.paper, &mut hasher);
        hasher.finish()
    }

    fn draw(&self) -> Result<DynamicImage, Option<String>> {
        let style = PageStyle {
            paper: self.paper,
            highlights: Vec::new(),
        };
        self.doc
            .render(self.page, self.width, &style)
            .map(DynamicImage::from)
            .map_err(|error| Some(error.to_string()))
    }
}

/// What a figure's pixels depend on besides its source.
#[derive(Clone)]
pub(super) struct FigureContext {
    pub(super) base_dir: Option<PathBuf>,
    /// Pictures that came with the document.
    pub(super) assets: Assets,
    pub(super) theme: Arc<ResolvedTheme>,
    /// Identity of `theme`, cheap to compare.
    pub(super) theme_key: u64,
    pub(super) font_dirs: Arc<[PathBuf]>,
    pub(super) page: Rgb,
    pub(super) cell: (u32, u32),
    /// Where the pictures are, if the text was read from pages.
    pub(super) cuttings: Option<Cuttings>,
}

/// Figures on the pages of a document, to show in its text.
#[derive(Clone)]
pub(super) struct Cuttings {
    pub(super) doc: PagedDocument,
    /// Tells `doc` from every other document.
    pub(super) id: u64,
    pub(super) figures: Arc<[PageFigure]>,
    pub(super) paper: Paper,
}

impl Cuttings {
    /// What an image in the text stands for, and how wide to draw it.
    fn find(&self, src: &str, cell: (u32, u32)) -> Option<(&PageFigure, u32)> {
        /// Points in a cell, so that a figure keeps its size relative to the
        /// text: half the size of common body text.
        const CELL_WIDTH: f32 = 5.0;
        let number: usize = src.strip_prefix(PageFigure::SCHEME)?.parse().ok()?;
        let figure = self.figures.get(number)?;
        let cells = figure.rect.width() / CELL_WIDTH;
        let cell_px = u16::try_from(cell.0).map_or(f32::from(u16::MAX), f32::from);
        Some((figure, whole_pixel(cells * cell_px).clamp(1, MAX_IMAGE_DIM)))
    }

    fn draw(&self, src: &str, cell: (u32, u32)) -> Option<DynamicImage> {
        let (figure, width) = self.find(src, cell)?;
        let image = self.doc.render_figure(figure, width, self.paper).ok()?;
        Some(DynamicImage::from(image))
    }
}

impl FigureContext {
    pub(super) fn key(&self, source: &FigureSource) -> FigureKey {
        let mut hasher = DefaultHasher::new();
        source.hash(&mut hasher);
        if let (FigureSource::Image { .. }, Some(cuttings)) = (source, &self.cuttings) {
            (cuttings.id, self.cell).hash(&mut hasher);
            hash_paper(cuttings.paper, &mut hasher);
        } else if let FigureSource::Image { src, .. } = source
            && let Some(content) = self.assets.fingerprint(src)
        {
            (content, self.cell).hash(&mut hasher);
        } else if let FigureSource::Image { src, .. } = source {
            // A changed file gets a new key, so live reload refreshes it.
            let path = resolve(src, self.base_dir.as_deref());
            path.as_ref()
                .and_then(|path| std::fs::metadata(path).ok())
                .and_then(|meta| meta.modified().ok())
                .hash(&mut hasher);
            (path, self.cell).hash(&mut hasher);
        } else {
            (self.theme_key, self.page, self.cell, &self.font_dirs).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// What stays the same when the figure is drawn again: in other colors, or
    /// from a file that was edited.
    fn identity(&self, source: &FigureSource) -> u64 {
        let mut hasher = DefaultHasher::new();
        let document = self.cuttings.as_ref().map(|cuttings| cuttings.id);
        (source, &self.base_dir, document, self.cell).hash(&mut hasher);
        if let FigureSource::Image { src, .. } = source {
            self.assets.fingerprint(src).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Pixels, or why there are none if that's worth telling the reader.
    fn load(&self, source: &FigureSource) -> Result<(DynamicImage, Kind), Option<String>> {
        let image = match source {
            FigureSource::Mermaid(source) => {
                return mermaid_image(source, &self.theme, self.page, self.cell)
                    .map(|image| (image, Kind::Flow))
                    .map_err(Some);
            }
            FigureSource::Image { src, size } => match &self.cuttings {
                Some(cuttings) => cuttings
                    .draw(src, self.cell)
                    .map(|image| (image, Kind::Flow)),
                None => load_image(src, *size, self),
            },
            FigureSource::Math(source) => {
                math_image(source, &self.theme, &self.font_dirs, self.page, self.cell)
                    .map(|image| (image, Kind::Flow))
            }
            FigureSource::Heading { level, text, width } => {
                let ink = Palette::new(&self.theme).heading(*level);
                set_title(text, *level, *width, &self.theme, self.cell)
                    .and_then(|title| title_image(&title, &self.theme, self.cell, self.page, ink))
                    .map(|image| (image, Kind::Title))
            }
        };
        image.ok_or(None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Drawn for this terminal. Layout waits to hear how large it is.
    Flow,
    /// The same for a picture as it was found, whose pixels are those of a web
    /// page.
    Picture,
    /// Measured in advance, and so cheap to draw again that the pixels go once
    /// encoded.
    Title,
    /// Measured in advance.
    Sheet,
}

enum Pixels {
    /// On their way, for the figure with this identity.
    Loading(u64),
    Failed(Option<String>),
    Ready {
        image: Arc<DynamicImage>,
        used: u64,
        kind: Kind,
    },
}

enum Job {
    Load(FigureKey, FigureSource, Arc<FigureContext>),
    Draw(FigureKey, Sheet),
    Encode(Slot, Arc<DynamicImage>, Arc<[Highlight]>),
}

enum Done {
    Loaded(FigureKey, Result<(DynamicImage, Kind), Option<String>>),
    Encoded(Slot, Option<Picture>),
}

#[derive(Default)]
struct Queue {
    loads: VecDeque<Job>,
    draws: VecDeque<Job>,
    encodes: VecDeque<Job>,
    /// What workers are on right now, so frames don't queue it again.
    drawing: HashSet<FigureKey>,
    encoding: HashSet<Slot>,
    closed: bool,
}

/// Something a frame wants to draw.
struct Want {
    slot: Slot,
    sheet: Option<Sheet>,
    marks: Arc<[Highlight]>,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl Shared {
    fn with<T>(&self, f: impl FnOnce(&mut Queue) -> T) -> T {
        f(&mut self.queue.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn next(&self) -> Option<Job> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if queue.closed {
                return None;
            }
            if let Some(job) = queue.encodes.pop_front() {
                if let Job::Encode(slot, ..) = &job {
                    queue.encoding.insert(*slot);
                }
                return Some(job);
            }
            if let Some(job) = queue.draws.pop_front() {
                if let Job::Draw(key, _) = &job {
                    queue.drawing.insert(*key);
                }
                return Some(job);
            }
            if let Some(job) = queue.loads.pop_front() {
                return Some(job);
            }
            queue = self
                .wake
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// What a [`FigureStore::poll`] turned up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Progress {
    /// New pixels arrived, so sizes changed and the layout is stale.
    pub(super) layout: bool,
    /// Something wanted on screen is now drawable.
    pub(super) paint: bool,
}

/// Loads, encodes, and caches every figure the reader draws.
pub(super) struct FigureStore {
    picker: Option<Picker>,
    shared: Arc<Shared>,
    done: Receiver<Done>,
    pixels: HashMap<FigureKey, Pixels>,
    /// How large each figure last came out and what kind it was, by identity.
    /// Layout goes by this until it's drawn again, so that a page keeps still
    /// when its colors change.
    outlines: HashMap<u64, ((u32, u32), Kind)>,
    encoded: HashMap<Slot, Option<Picture>>,
    /// Encoded slots, least recently drawn first.
    recency: VecDeque<Slot>,
    /// The last encoded version of each band, to show until a newer one with
    /// other marks is ready.
    latest: HashMap<(FigureKey, u16), Slot>,
    wanted: Vec<Want>,
    /// What [`Self::hold_for`] found on the side.
    unreported: Progress,
    tick: u64,
}

impl FigureStore {
    pub(super) fn new(picker: Option<Picker>) -> Self {
        let shared = Arc::new(Shared::default());
        let (tx, done) = channel();
        if let Some(picker) = &picker {
            spawn_workers(picker, &shared, &tx);
        }
        Self {
            picker,
            shared,
            done,
            pixels: HashMap::new(),
            outlines: HashMap::new(),
            encoded: HashMap::new(),
            recency: VecDeque::new(),
            latest: HashMap::new(),
            wanted: Vec::new(),
            unreported: Progress::default(),
            tick: 0,
        }
    }

    /// Whether pictures come out sharp enough to read a page.
    pub(super) fn shows_pages(&self) -> bool {
        self.picker
            .as_ref()
            .is_some_and(|picker| picker.protocol_type() != ProtocolType::Halfblocks)
    }

    /// Terminal cell size in pixels.
    pub(super) fn cell(&self) -> (u32, u32) {
        self.picker.as_ref().map_or((10, 20), |picker| {
            let size = picker.font_size();
            (u32::from(size.width.max(1)), u32::from(size.height.max(1)))
        })
    }

    pub(super) fn sizes<'a>(&'a self, context: &'a FigureContext, max_rows: u16) -> Sizes<'a> {
        Sizes {
            store: self,
            context,
            max_rows,
            missing: RefCell::new(Vec::new()),
        }
    }

    /// Queue sources that layout asked about but nothing has loaded yet.
    pub(super) fn load(
        &mut self,
        missing: Vec<(FigureKey, FigureSource)>,
        context: &Arc<FigureContext>,
    ) {
        for (key, source) in missing {
            if self.pixels.contains_key(&key) {
                continue;
            }
            let identity = context.identity(&source);
            self.pixels.insert(key, Pixels::Loading(identity));
            let job = Job::Load(key, source, Arc::clone(context));
            self.shared.with(|queue| queue.loads.push_back(job));
        }
        self.shared.wake.notify_all();
    }

    /// Mark these pixels as in use and drop the stalest ones over budget.
    pub(super) fn retain_used(&mut self, keys: &[FigureKey]) {
        self.tick += 1;
        for key in keys {
            if let Some(Pixels::Ready { used, .. }) = self.pixels.get_mut(key) {
                *used = self.tick;
            }
        }
        let mut ready: Vec<(u64, FigureKey, u64)> = self
            .pixels
            .iter()
            .filter_map(|(key, pixels)| match pixels {
                Pixels::Ready { image, used, .. } => Some((*used, *key, pixel_bytes(image))),
                _ => None,
            })
            .collect();
        let mut total: u64 = ready.iter().map(|(_, _, bytes)| bytes).sum();
        ready.sort_unstable();
        for (used, key, bytes) in ready {
            if total <= PIXEL_BUDGET || used == self.tick {
                break;
            }
            self.pixels.remove(&key);
            total -= bytes;
        }
    }

    /// Give in-flight loads up to `patience` to finish, so documents with quick
    /// local images open without them popping in.
    pub(super) fn settle(&mut self, patience: Duration) -> Progress {
        let deadline = Instant::now() + patience;
        let mut progress = Progress::default();
        while self.loading() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.done.recv_timeout(left) {
                Ok(done) => self.accept(done, &mut progress),
                Err(_) => break,
            }
        }
        progress
    }

    /// Whether there's something to see in any of these slots.
    pub(super) fn shows_any(&self, slots: &[Slot]) -> bool {
        slots.iter().any(|slot| self.settled(*slot))
    }

    /// Wait a moment for these slots. The screen keeps what it shows until then,
    /// so a jump goes from page to page, and a theme to the next, without empty
    /// paper in between. Call after [`Self::end_frame`].
    pub(super) fn hold_for(&mut self, slots: &[Slot], patience: Duration) {
        let deadline = Instant::now() + patience;
        let mut progress = std::mem::take(&mut self.unreported);
        while !slots.iter().all(|slot| self.settled(*slot)) {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(done) = self.done.recv_timeout(left) else {
                break;
            };
            self.accept(done, &mut progress);
            // Pages that were just drawn can be encoded now.
            self.end_frame();
        }
        self.unreported = progress;
    }

    /// Whether waiting won't change how this slot looks.
    fn settled(&self, slot: Slot) -> bool {
        self.encoded.contains_key(&slot)
            || self.protocol(slot).is_some()
            || matches!(self.pixels.get(&slot.key), Some(Pixels::Failed(_)))
    }

    /// Take in whatever the workers finished.
    pub(super) fn poll(&mut self) -> Progress {
        let mut progress = std::mem::take(&mut self.unreported);
        while let Ok(done) = self.done.try_recv() {
            self.accept(done, &mut progress);
        }
        progress
    }

    fn accept(&mut self, done: Done, progress: &mut Progress) {
        match done {
            Done::Loaded(key, image) => {
                let sheet = self.shared.with(|queue| queue.drawing.remove(&key));
                let title = matches!(image, Ok((_, Kind::Title)));
                progress.layout |= !sheet && !title && !matches!(image, Err(None));
                progress.paint |= sheet || image.is_ok();
                if let Some(Pixels::Loading(identity)) = self.pixels.get(&key) {
                    match &image {
                        Ok((_, Kind::Title | Kind::Sheet)) => None,
                        Ok((image, kind)) => {
                            let outline = (image.dimensions(), *kind);
                            self.outlines.insert(*identity, outline)
                        }
                        Err(_) => self.outlines.remove(identity),
                    };
                }
                let pixels = match image {
                    Ok((image, kind)) => Pixels::Ready {
                        image: Arc::new(image),
                        used: self.tick,
                        kind,
                    },
                    Err(reason) => Pixels::Failed(reason),
                };
                self.pixels.insert(key, pixels);
            }
            Done::Encoded(slot, protocol) => {
                self.shared.with(|queue| queue.encoding.remove(&slot));
                progress.paint |= self.wants(slot);
                if let Part::Band { row, .. } = slot.part {
                    self.latest.insert((slot.key, row), slot);
                }
                self.encoded.insert(slot, protocol);
                if let Some(Pixels::Ready {
                    kind: Kind::Title, ..
                }) = self.pixels.get(&slot.key)
                {
                    self.pixels.remove(&slot.key);
                }
                self.recency.push_back(slot);
                self.evict();
            }
        }
    }

    fn evict(&mut self) {
        let cell = self.cell();
        let mut total: u64 = self
            .encoded
            .keys()
            .map(|slot| slot_bytes(*slot, cell))
            .sum();
        while total > ENCODED_BUDGET {
            let Some(at) = self.recency.iter().position(|slot| !self.wants(*slot)) else {
                break;
            };
            if let Some(slot) = self.recency.remove(at) {
                self.encoded.remove(&slot);
                self.latest.retain(|_, latest| *latest != slot);
                total -= slot_bytes(slot, cell);
            }
        }
    }

    /// Encode everything again, for when the terminal dropped its images.
    pub(super) fn forget_encoded(&mut self) {
        self.encoded.clear();
        self.recency.clear();
        self.latest.clear();
    }

    pub(super) fn loading(&self) -> bool {
        self.pixels
            .values()
            .any(|pixels| matches!(pixels, Pixels::Loading(_)))
    }

    /// Whether any worker still owes a result.
    pub(super) fn busy(&self) -> bool {
        self.loading()
            || self.shared.with(|queue| {
                !queue.encodes.is_empty()
                    || !queue.encoding.is_empty()
                    || !queue.draws.is_empty()
                    || !queue.drawing.is_empty()
            })
    }

    // ─── Per frame ───────────────────────────────────────────────

    pub(super) fn begin_frame(&mut self) {
        self.wanted.clear();
    }

    fn wants(&self, slot: Slot) -> bool {
        self.wanted.iter().any(|want| want.slot == slot)
    }

    /// Ask for a slot. Call in order of urgency.
    pub(super) fn want(&mut self, slot: Slot) {
        self.ask(Want {
            slot,
            sheet: None,
            marks: Arc::default(),
        });
    }

    /// Ask for a band of a page, with these marks on it.
    pub(super) fn want_band(&mut self, slot: Slot, sheet: Sheet, marks: Arc<[Highlight]>) {
        self.ask(Want {
            slot,
            sheet: Some(sheet),
            marks,
        });
    }

    fn ask(&mut self, want: Want) {
        let slot = want.slot;
        if self.wants(slot) {
            return;
        }
        self.wanted.push(want);
        if self.encoded.contains_key(&slot) {
            self.recency.retain(|other| *other != slot);
            self.recency.push_back(slot);
        }
    }

    /// Whether nothing has been done yet towards drawing this slot.
    pub(super) fn untouched(&self, slot: Slot) -> bool {
        !self.encoded.contains_key(&slot) && !self.pixels.contains_key(&slot.key)
    }

    pub(super) fn protocol(&self, slot: Slot) -> Option<&Picture> {
        let drawn = self.encoded.get(&slot).or_else(|| {
            let Part::Band { row, .. } = slot.part else {
                return None;
            };
            self.encoded.get(self.latest.get(&(slot.key, row))?)
        });
        drawn.and_then(Option::as_ref)
    }

    /// Why a page can't be drawn.
    pub(super) fn failure(&self, key: FigureKey) -> Option<&str> {
        match self.pixels.get(&key) {
            Some(Pixels::Failed(reason)) => reason.as_deref(),
            _ => None,
        }
    }

    pub(super) fn end_frame(&mut self) {
        let mut encodes = Vec::new();
        let mut draws: Vec<(FigureKey, Sheet)> = Vec::new();
        for want in &self.wanted {
            let slot = want.slot;
            if self.encoded.contains_key(&slot) {
                continue;
            }
            match (self.pixels.get(&slot.key), &want.sheet) {
                (Some(Pixels::Ready { image, .. }), _) => {
                    encodes.push((slot, Arc::clone(image), Arc::clone(&want.marks)));
                }
                (None, Some(sheet)) if draws.iter().all(|(key, _)| *key != slot.key) => {
                    draws.push((slot.key, sheet.clone()));
                }
                _ => {}
            }
        }
        self.shared.with(|queue| {
            queue.encodes = encodes
                .into_iter()
                .filter(|(slot, ..)| !queue.encoding.contains(slot))
                .map(|(slot, image, marks)| Job::Encode(slot, image, marks))
                .collect();
            queue.draws = draws
                .into_iter()
                .filter(|(key, _)| !queue.drawing.contains(key))
                .map(|(key, sheet)| Job::Draw(key, sheet))
                .collect();
        });
        self.shared.wake.notify_all();
    }
}

impl Drop for FigureStore {
    fn drop(&mut self) {
        self.shared.with(|queue| queue.closed = true);
        self.shared.wake.notify_all();
    }
}

/// Layout's view of the store: known sizes, plus a note of what's missing.
pub(super) struct Sizes<'a> {
    store: &'a FigureStore,
    context: &'a FigureContext,
    max_rows: u16,
    missing: RefCell<Vec<(FigureKey, FigureSource)>>,
}

impl Sizes<'_> {
    pub(super) fn into_missing(self) -> Vec<(FigureKey, FigureSource)> {
        self.missing.into_inner()
    }
}

impl FigureSizes for Sizes<'_> {
    fn cells(&self, source: &FigureSource, max_cols: usize) -> Option<(u16, u16)> {
        let picker = self.store.picker.as_ref()?;
        if let FigureSource::Heading { level, text, width } = source {
            if picker.protocol_type() == ProtocolType::Halfblocks {
                return None;
            }
            let context = self.context;
            return set_title(text, *level, *width, &context.theme, context.cell)
                .map(|title| (title.cols, title.rows));
        }
        let key = self.context.key(source);
        let (dimensions, kind) = match self.store.pixels.get(&key) {
            Some(Pixels::Ready { image, kind, .. }) => (image.dimensions(), *kind),
            Some(Pixels::Failed(_)) => return None,
            waiting => {
                if waiting.is_none() {
                    self.missing.borrow_mut().push((key, source.clone()));
                }
                let identity = self.context.identity(source);
                *self.store.outlines.get(&identity)?
            }
        };
        let cell = self.context.cell;
        let max_cols = u32::try_from(max_cols).unwrap_or(u32::MAX);
        // Photos should fit on screen whole; diagrams stay readable and scroll
        // instead.
        let (pixels, max_rows) = match source {
            FigureSource::Image { size, .. } => (
                wished(dimensions, kind, *size, cell, max_cols),
                u32::from(self.max_rows).clamp(1, MAX_ROWS),
            ),
            _ => (dimensions, MAX_ROWS),
        };
        Some(fit(pixels, cell, max_cols, max_rows).0)
    }

    fn problem(&self, source: &FigureSource) -> Option<&str> {
        match self.store.pixels.get(&self.context.key(source)) {
            Some(Pixels::Failed(reason)) => reason.as_deref(),
            _ => None,
        }
    }
}

/// Pixels of this display to a pixel of a web page. A line of text is about 20
/// of the latter high, and near that size pictures are better left sharp.
fn density(cell: (u32, u32)) -> f32 {
    let density = u16::try_from(cell.1).map_or(1.0, f32::from) / 20.0;
    if density < 1.25 { 1.0 } else { density }
}

/// The pixels a picture should take up if there is room for it.
fn wished(
    (width, height): (u32, u32),
    kind: Kind,
    size: PictureSize,
    cell: (u32, u32),
    max_cols: u32,
) -> (u32, u32) {
    let web = |px: u16| whole_pixel(f32::from(px) * density(cell)).max(1);
    let scaled = |value: u32, to: u32, from: u32| {
        let value = u64::from(value) * u64::from(to) / u64::from(from.max(1));
        u32::try_from(value.max(1)).unwrap_or(u32::MAX)
    };
    let to_width = |to: u32| (to, scaled(height, to, width));
    match size {
        PictureSize::Width(px) => to_width(web(px)),
        PictureSize::Height(px) => (scaled(width, web(px), height), web(px)),
        PictureSize::Share(percent) => {
            let room = max_cols.saturating_mul(cell.0);
            to_width(scaled(room, u32::from(percent), 100))
        }
        PictureSize::Natural if kind == Kind::Picture => {
            to_width(whole_pixel(fraction(width) * density(cell)))
        }
        PictureSize::Natural => (width, height),
    }
}

/// Cells and pixels a figure takes: its size, shrunk to fit, never blown up.
fn fit(
    (width, height): (u32, u32),
    cell: (u32, u32),
    max_cols: u32,
    max_rows: u32,
) -> ((u16, u16), (u32, u32)) {
    let (width, height) = (u64::from(width.max(1)), u64::from(height.max(1)));
    let box_w = u64::from(cell.0) * u64::from(max_cols.max(1));
    let box_h = u64::from(cell.1) * u64::from(max_rows.max(1));
    let (mut w, mut h) = (width, height);
    if w > box_w {
        (w, h) = (box_w, (height * box_w / width).max(1));
    }
    if h > box_h {
        (w, h) = ((width * box_h / height).max(1), box_h);
    }
    let cells =
        |px: u64, unit: u32| u16::try_from(px.div_ceil(u64::from(unit.max(1)))).unwrap_or(u16::MAX);
    (
        (cells(w, cell.0), cells(h, cell.1)),
        (
            u32::try_from(w).unwrap_or(u32::MAX),
            u32::try_from(h).unwrap_or(u32::MAX),
        ),
    )
}

fn pixel_bytes(image: &DynamicImage) -> u64 {
    u64::from(image.width())
        * u64::from(image.height())
        * u64::from(image.color().bytes_per_pixel())
}

fn slot_bytes(slot: Slot, cell: (u32, u32)) -> u64 {
    u64::from(slot.cols) * u64::from(cell.0) * u64::from(slot.rows) * u64::from(cell.1) * 4
}

// ─── Workers ─────────────────────────────────────────────────────

fn spawn_workers(picker: &Picker, shared: &Arc<Shared>, tx: &Sender<Done>) {
    let count = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 6));
    for idx in 0..count {
        let (picker, shared, tx) = (picker.clone(), Arc::clone(shared), tx.clone());
        let _ = std::thread::Builder::new()
            .name(format!("silkprint-figures-{idx}"))
            .spawn(move || {
                while let Some(job) = shared.next() {
                    if tx.send(run(&picker, job)).is_err() {
                        break;
                    }
                }
            });
    }
}

/// Run one job. A decoder or renderer that panics on a hostile file costs that
/// figure, not the reader.
fn run(picker: &Picker, job: Job) -> Done {
    match job {
        Job::Load(key, source, context) => {
            let image = catch_unwind(AssertUnwindSafe(|| context.load(&source)));
            Done::Loaded(key, image.unwrap_or(Err(None)))
        }
        Job::Draw(key, sheet) => {
            let image = catch_unwind(AssertUnwindSafe(|| sheet.draw()));
            let image = image.unwrap_or(Err(None));
            Done::Loaded(key, image.map(|image| (image, Kind::Sheet)))
        }
        Job::Encode(slot, image, marks) => {
            let protocol = catch_unwind(AssertUnwindSafe(|| match slot.part {
                Part::Whole => encode(picker, slot, &image),
                Part::Band { row, .. } => encode_band(picker, slot, row, &image, &marks),
            }));
            Done::Encoded(slot, protocol.ok().flatten())
        }
    }
}

/// What to put behind a picture that would vanish on the page, like a black
/// logo without a background on a dark theme.
fn card(image: &DynamicImage, page: Rgb) -> Option<Rgb> {
    /// Enough pixels to judge by.
    const SAMPLES: usize = 20_000;
    if !image.color().has_alpha() {
        return None;
    }
    let every = pixel_count(image).div_ceil(SAMPLES).max(1);
    let samples = image.pixels().step_by(every);
    let seen = pixel_count(image).div_ceil(every);
    let ink: Vec<Rgb> = samples
        .filter(|(_, _, Rgba([.., alpha]))| *alpha > 127)
        .map(|(_, _, Rgba([r, g, b, _]))| Rgb(r, g, b))
        .collect();
    // Only the corners are clear, as in a picture of a window.
    if (seen - ink.len()) * 20 < seen {
        return None;
    }
    let lost = |paper: Rgb| {
        ink.iter()
            .filter(|ink| contrast(**ink, paper) < 1.5)
            .count()
    };
    let other = if luminance(page) < 0.2 {
        Rgb(255, 255, 255)
    } else {
        Rgb(24, 24, 27)
    };
    let gone = lost(page);
    (gone * 3 > ink.len() && lost(other) < gone).then_some(other)
}

fn pixel_count(image: &DynamicImage) -> usize {
    let count = u64::from(image.width()) * u64::from(image.height());
    usize::try_from(count).unwrap_or(usize::MAX)
}

/// Pixels to draw a figure with in its slot.
fn drawn_size(image: &DynamicImage, slot: Slot, cell: (u32, u32)) -> (u32, u32) {
    let (cols, rows) = (u32::from(slot.cols), u32::from(slot.rows));
    let (cells, pixels) = fit(image.dimensions(), cell, cols, rows);
    if cells == (slot.cols, slot.rows) {
        return pixels;
    }
    // Layout made more room than the picture has pixels.
    let grown = |side: u32| side.saturating_mul(MAX_IMAGE_DIM);
    let picture = (grown(image.width()), grown(image.height()));
    fit(picture, cell, cols, rows).1
}

/// Scale the pixels to the slot and hand them to the terminal protocol. The
/// canvas is exactly the slot's cells, so the protocol never rescales.
fn encode(picker: &Picker, slot: Slot, image: &DynamicImage) -> Option<Picture> {
    let font = picker.font_size();
    let cell = (u32::from(font.width.max(1)), u32::from(font.height.max(1)));
    let (width, height) = drawn_size(image, slot, cell);
    let Rgb(r, g, b) = slot.page;
    let mut canvas = RgbaImage::from_pixel(
        u32::from(slot.cols) * cell.0,
        u32::from(slot.rows) * cell.1,
        Rgba([r, g, b, 255]),
    );
    if let Some(Rgb(r, g, b)) = card(image, slot.page) {
        let card = RgbaImage::from_pixel(width, height, Rgba([r, g, b, 255]));
        imageops::overlay(&mut canvas, &card, 0, 0);
    }
    if image.dimensions() == (width, height) {
        imageops::overlay(&mut canvas, &image.to_rgba8(), 0, 0);
    } else {
        let filter = if width > image.width() {
            imageops::FilterType::CatmullRom
        } else {
            imageops::FilterType::Triangle
        };
        let scaled = image.resize_exact(width, height, filter);
        imageops::overlay(&mut canvas, &scaled.to_rgba8(), 0, 0);
    }
    Picture::new(picker, canvas, Size::new(slot.cols, slot.rows))
}

/// The same for a band of a page, painting its marks on the way. Marks are in
/// pixels of the page as it is shown.
fn encode_band(
    picker: &Picker,
    slot: Slot,
    row: u16,
    image: &DynamicImage,
    marks: &[Highlight],
) -> Option<Picture> {
    let font = picker.font_size();
    let cell = (u32::from(font.width.max(1)), u32::from(font.height.max(1)));
    let width = u32::from(slot.cols) * cell.0;
    // Huge pages come smaller than asked for, so rows are counted at the size
    // shown and looked up at the size drawn.
    let convert = |value: u32, from: u32, to: u32| {
        let value = u64::from(value) * u64::from(to) / u64::from(from.max(1));
        u32::try_from(value).unwrap_or(u32::MAX)
    };
    let height = convert(image.height(), image.width(), width);
    let top = u32::from(row) * cell.1;
    let bottom = (top + u32::from(slot.rows) * cell.1).min(height);

    // Marks that cross into a neighboring band are painted whole, so both
    // halves judge the colors under them alike.
    let (from, to) = marks.iter().fold((top, bottom), |(from, to), mark| {
        (
            from.min(whole_pixel(mark.rect.y0.floor())),
            to.max(whole_pixel(mark.rect.y1.ceil())).min(height),
        )
    });
    let rows = to.checked_sub(from).filter(|rows| *rows > 0)?;
    let source = |row: u32| convert(row, width, image.width());
    let strip = image.crop_imm(0, source(from), image.width(), source(to) - source(from));
    let mut strip = if image.width() == width {
        strip.to_rgba8()
    } else {
        strip
            .resize_exact(width, rows, imageops::FilterType::Triangle)
            .to_rgba8()
    };
    for mark in marks {
        let rect = PageRect {
            y0: mark.rect.y0 - fraction(from),
            y1: mark.rect.y1 - fraction(from),
            ..mark.rect
        };
        Highlight { rect, ..*mark }.paint(&mut strip, 1.0);
    }

    let Rgb(r, g, b) = slot.page;
    let size = (width, u32::from(slot.rows) * cell.1);
    let mut canvas = RgbaImage::from_pixel(size.0, size.1, Rgba([r, g, b, 255]));
    imageops::overlay(&mut canvas, &strip, 0, i64::from(from) - i64::from(top));
    Picture::new(picker, canvas, Size::new(slot.cols, slot.rows))
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions
)]
fn whole_pixel(value: f32) -> u32 {
    value.max(0.0) as u32
}

#[allow(clippy::cast_precision_loss, clippy::as_conversions)]
fn fraction(value: u32) -> f32 {
    value as f32
}

// ─── Image files ─────────────────────────────────────────────────

fn load_image(
    src: &str,
    size: PictureSize,
    context: &FigureContext,
) -> Option<(DynamicImage, Kind)> {
    let bytes = if let Some(bytes) = context.assets.get(src) {
        Cow::Borrowed(bytes.as_ref())
    } else if crate::render::image::is_remote_image(src) {
        Cow::Owned(crate::render::image::fetch_remote_image(src).ok()?.0)
    } else {
        Cow::Owned(std::fs::read(resolve(src, context.base_dir.as_deref())?).ok()?)
    };
    if is_svg(src, &bytes) {
        let density = density(context.cell);
        let limits = RasterLimits {
            scale: density,
            width: match size {
                PictureSize::Width(px) => Some(f32::from(px) * density),
                _ => None,
            },
            ..SVG_LIMITS
        };
        return raster_svg(&bytes, None, limits).map(|image| (image, Kind::Flow));
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    Some((image, Kind::Picture))
}

/// Remote badges often serve SVG without saying so in the URL.
fn is_svg(src: &str, bytes: &[u8]) -> bool {
    let named = src
        .split(['?', '#'])
        .next()
        .and_then(|path| path.rsplit('.').next())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
    let head = &bytes[..bytes.len().min(512)];
    named || String::from_utf8_lossy(head).contains("<svg")
}

/// The file behind a picture's address, if a document in `base` may show it.
/// Documents from the network have no `base` and never reach the disk.
fn resolve(src: &str, base: Option<&Path>) -> Option<PathBuf> {
    if crate::render::image::is_remote_image(src) {
        return None;
    }
    resolve_in_project(Path::new(src), base?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: (u32, u32) = (10, 20);

    fn context(base_dir: Option<PathBuf>) -> Arc<FigureContext> {
        Arc::new(FigureContext {
            base_dir,
            assets: Assets::default(),
            theme: Arc::new(super::super::load_theme_or_default("silk-light")),
            theme_key: 1,
            font_dirs: Arc::from([]),
            page: Rgb(255, 255, 255),
            cell: CELL,
            cuttings: None,
        })
    }

    fn wait(store: &mut FigureStore) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while store.busy() && Instant::now() < deadline {
            store.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
        store.poll();
    }

    fn png(dir: &Path, name: &str, width: u32, height: u32) {
        RgbaImage::from_pixel(width, height, Rgba([255, 0, 128, 255]))
            .save(dir.join(name))
            .expect("write png");
    }

    #[test]
    fn figures_keep_natural_size_and_only_ever_shrink() {
        assert_eq!(fit((100, 100), CELL, 40, 50).0, (10, 5));
        assert_eq!(fit((800, 200), CELL, 40, 50).0, (40, 5));
        assert_eq!(fit((400, 4000), CELL, 80, 30).0, (6, 30));
        assert_eq!(fit((1, 1), CELL, 80, 30).0, (1, 1));
        assert_eq!(fit((0, 0), CELL, 0, 0).0, (1, 1));
    }

    fn picture(src: &str, size: PictureSize) -> FigureSource {
        FigureSource::Image {
            src: src.to_string(),
            size,
        }
    }

    #[test]
    fn pictures_take_the_room_they_would_on_a_web_page() {
        let dense = (20, 40);
        let wish = |kind, size, cell| wished((300, 100), kind, size, cell, 80);
        let natural = PictureSize::Natural;
        assert_eq!(wish(Kind::Picture, natural, CELL), (300, 100));
        assert_eq!(wish(Kind::Picture, natural, (9, 22)), (300, 100));
        assert_eq!(wish(Kind::Picture, natural, dense), (600, 200));
        assert_eq!(wish(Kind::Flow, natural, dense), (300, 100));
        for kind in [Kind::Picture, Kind::Flow] {
            assert_eq!(wish(kind, PictureSize::Width(150), CELL), (150, 50));
            assert_eq!(wish(kind, PictureSize::Width(150), dense), (300, 100));
            assert_eq!(wish(kind, PictureSize::Height(50), dense), (300, 100));
            assert_eq!(wish(kind, PictureSize::Share(50), CELL), (400, 133));
        }
    }

    #[test]
    fn a_picture_gets_a_card_only_where_it_would_vanish() {
        const WHITE: Rgb = Rgb(255, 255, 255);
        const DARK: Rgb = Rgb(18, 16, 26);
        let logo = |ink: &str| {
            let svg = format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'>\
                 <circle cx='20' cy='20' r='12' fill='{ink}'/></svg>"
            );
            raster_svg(svg.as_bytes(), None, SVG_LIMITS).expect("svg")
        };
        assert_eq!(card(&logo("black"), DARK), Some(WHITE));
        assert_eq!(card(&logo("black"), WHITE), None);
        assert!(card(&logo("white"), WHITE).is_some());
        assert_eq!(card(&logo("white"), DARK), None);
        assert_eq!(card(&logo("#e135ff"), DARK), None);
        assert_eq!(card(&logo("none"), DARK), None, "nothing to see at all");
        let photo = DynamicImage::from(image::RgbImage::new(9, 9));
        assert_eq!(card(&photo, DARK), None, "it has a background");
        let window = RgbaImage::from_fn(40, 40, |x, y| Rgba([0, 0, 0, u8::from(x + y > 2) * 255]));
        assert_eq!(card(&window.into(), DARK), None, "round corners stay dark");
    }

    #[test]
    fn a_picture_with_too_few_pixels_fills_its_slot() {
        let slot = Slot {
            key: 1,
            cols: 12,
            rows: 4,
            page: Rgb(0, 0, 0),
            part: Part::Whole,
        };
        let image = RgbaImage::from_pixel(30, 20, Rgba([255, 0, 0, 255])).into();
        assert_eq!(drawn_size(&image, slot, CELL), (120, 80));
        let exact = RgbaImage::new(115, 71).into();
        assert_eq!(drawn_size(&exact, slot, CELL), (115, 71), "left sharp");
    }

    #[test]
    fn a_figure_loads_then_encodes_at_exactly_its_slot() {
        let dir = tempfile::tempdir().expect("tempdir");
        png(dir.path(), "a.png", 205, 90);
        let context = context(Some(dir.path().to_path_buf()));
        let source = picture("a.png", PictureSize::Natural);
        let mut store = FigureStore::new(Some(Picker::halfblocks()));

        let sizes = store.sizes(&context, 40);
        assert_eq!(sizes.cells(&source, 80), None, "not loaded yet");
        let missing = sizes.into_missing();
        store.load(missing, &context);
        assert!(store.settle(Duration::from_secs(20)).layout);

        let (cols, rows) = store.sizes(&context, 40).cells(&source, 80).expect("size");
        assert_eq!((cols, rows), (21, 5));

        let slot = Slot {
            key: context.key(&source),
            cols,
            rows,
            page: context.page,
            part: Part::Whole,
        };
        store.begin_frame();
        store.want(slot);
        store.end_frame();
        wait(&mut store);
        let size = store.protocol(slot).expect("encoded").size();
        assert_eq!((size.width, size.height), (cols, rows));
    }

    #[test]
    fn each_frame_replaces_the_encode_queue() {
        let mut store = FigureStore::new(Some(Picker::halfblocks()));
        store.shared.with(|queue| queue.closed = true);
        store.shared.wake.notify_all();
        let slots: Vec<Slot> = (0..3)
            .map(|key| Slot {
                key,
                cols: 1,
                rows: 1,
                page: Rgb(0, 0, 0),
                part: Part::Whole,
            })
            .collect();
        for slot in &slots {
            store.pixels.insert(
                slot.key,
                Pixels::Ready {
                    image: Arc::new(DynamicImage::new_rgba8(1, 1)),
                    used: 0,
                    kind: Kind::Flow,
                },
            );
        }
        let queued = |store: &FigureStore| store.shared.with(|queue| queue.encodes.len());

        store.begin_frame();
        store.want(slots[0]);
        store.want(slots[1]);
        store.end_frame();
        assert_eq!(queued(&store), 2);

        store.begin_frame();
        store.want(slots[2]);
        store.end_frame();
        assert_eq!(queued(&store), 1, "figures that scrolled away are dropped");
    }

    #[test]
    fn unloadable_figures_fall_back_and_are_not_retried() {
        let context = context(None);
        let source = picture("missing.png", PictureSize::Natural);
        let mut store = FigureStore::new(Some(Picker::halfblocks()));
        let sizes = store.sizes(&context, 40);
        sizes.cells(&source, 80);
        let missing = sizes.into_missing();
        store.load(missing, &context);
        store.settle(Duration::from_secs(20));

        let sizes = store.sizes(&context, 40);
        assert_eq!(sizes.cells(&source, 80), None);
        assert_eq!(sizes.into_missing().len(), 0);
    }

    #[test]
    fn without_graphics_every_figure_is_text() {
        let store = FigureStore::new(None);
        let context = context(None);
        let sizes = store.sizes(&context, 40);
        assert_eq!(sizes.cells(&FigureSource::Math("x".into()), 80), None);
        assert!(sizes.into_missing().is_empty(), "nothing to load either");
    }

    #[cfg(unix)]
    #[test]
    fn local_images_stay_inside_the_project() {
        let root = tempfile::tempdir().expect("tempdir");
        let docs = root.path().join("docs");
        std::fs::create_dir(&docs).expect("mkdir");
        png(root.path(), "secret.png", 1, 1);
        png(&docs, "ok.png", 1, 1);
        std::os::unix::fs::symlink(root.path().join("secret.png"), docs.join("link.png"))
            .expect("symlink");

        assert!(resolve("ok.png", Some(&docs)).is_some());
        assert!(resolve("%6Fk.png", Some(&docs)).is_some());
        assert!(resolve("%2E%2E%2Fsecret.png", Some(&docs)).is_none());
        assert!(resolve("../secret.png", Some(&docs)).is_none());
        assert!(resolve("link.png", Some(&docs)).is_none());
        assert!(resolve("/etc/passwd", Some(&docs)).is_none());
        assert!(resolve("ok.png", None).is_none());

        // In a repository, the pictures next to the document's folder are fine.
        std::fs::create_dir(root.path().join(".git")).expect("mkdir");
        assert!(resolve("../secret.png", Some(&docs)).is_some());
        assert!(resolve("/etc/passwd", Some(&docs)).is_none());
    }

    #[test]
    fn svg_is_recognized_by_content_when_the_url_hides_it() {
        assert!(is_svg(
            "https://img.shields.io/badge/a-b",
            b"<svg xmlns=\"x\">"
        ));
        assert!(is_svg("logo.SVG?raw=1", b""));
        assert!(!is_svg("photo.png", b"\x89PNG"));
    }
}
