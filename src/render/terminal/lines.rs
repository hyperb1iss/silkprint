//! Laid-out terminal lines: the one intermediate both outputs consume.
//!
//! [`compose`](super::compose) lowers a [`RenderedDoc`](super::model::RenderedDoc)
//! into these at a known width. The one-shot path serializes them to ANSI
//! ([`super::ansi`]) and the TUI converts the visible slice to ratatui cells, so
//! neither has to re-parse the other's output to find links or images.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation as _;

use crate::render::image::PictureSize;

use super::layout::display_width;
use super::model::{LinkId, Rgb};
use super::style::Style;

/// A styled run of text within one terminal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
    pub link: Option<LinkId>,
    /// Gutters, bullets, padding, and borders: drawn, but never part of the
    /// document's own text, so copying skips them.
    pub decor: bool,
}

impl Run {
    pub fn text(text: impl Into<String>, style: Style, link: Option<LinkId>) -> Self {
        Self {
            text: text.into(),
            style,
            link,
            decor: false,
        }
    }

    pub fn decor(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
            link: None,
            decor: true,
        }
    }

    pub fn width(&self) -> usize {
        display_width(&self.text)
    }
}

/// One glyph of a [`Line`].
pub struct Cell<'a> {
    pub text: &'a str,
    pub run: &'a Run,
    pub cols: Range<usize>,
}

/// What a line belongs to beyond its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tag {
    #[default]
    None,
    /// Row `row` of `LaidOut::figures[id]`, drawn after the line's runs.
    Figure { id: usize, row: u16 },
    /// Part of the code block `LaidOut::codes[id]`.
    Code { id: usize },
}

/// Row `row` of `LaidOut::figures[id]`, drawn from cell `col` of the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beside {
    pub col: usize,
    pub id: usize,
    pub row: u16,
}

/// One terminal line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub runs: Vec<Run>,
    pub tag: Tag,
    /// Pictures next to each other, as in the row of a table.
    pub beside: Vec<Beside>,
    /// Set when the line continues the previous one because it wrapped: the
    /// text the break replaced, so search and copy can rejoin the original.
    pub glue: Option<&'static str>,
}

impl Line {
    pub fn blank() -> Self {
        Self::default()
    }

    /// Cells of padding and gutters before the content.
    pub fn indent(&self) -> usize {
        self.runs
            .iter()
            .take_while(|run| run.decor && run.link.is_none())
            .map(Run::width)
            .sum()
    }

    /// The pictures on this line: which one, its row, and the cell it starts at.
    pub fn figures(&self) -> impl Iterator<Item = (usize, u16, usize)> + '_ {
        let alone = match self.tag {
            Tag::Figure { id, row } => Some((id, row, self.indent())),
            _ => None,
        };
        let beside = self.beside.iter().map(|it| (it.id, it.row, it.col));
        alone.into_iter().chain(beside)
    }

    pub fn of(runs: Vec<Run>) -> Self {
        Self {
            runs,
            ..Self::default()
        }
    }

    pub fn width(&self) -> usize {
        self.runs.iter().map(Run::width).sum()
    }

    /// Everything on the line, decoration included.
    pub fn plain(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }

    /// Only the document's own text.
    pub fn content(&self) -> String {
        self.runs
            .iter()
            .filter(|run| !run.decor)
            .map(|run| run.text.as_str())
            .collect()
    }

    /// Make blank `cells` of the line lead somewhere.
    pub fn link_cells(&mut self, cells: &Range<usize>, link: LinkId) {
        let mut col = 0;
        for run in std::mem::take(&mut self.runs) {
            let inside = |at: usize| at.saturating_sub(col).min(run.width());
            let (start, end) = (inside(cells.start), inside(cells.end));
            col += run.width();
            if start == end || !run.text.bytes().all(|byte| byte == b' ') {
                self.runs.push(run);
                continue;
            }
            for (range, link) in [
                (0..start, run.link),
                (start..end, Some(link)),
                (end..run.text.len(), run.link),
            ] {
                if !range.is_empty() {
                    self.runs.push(Run {
                        text: run.text[range].to_string(),
                        link,
                        ..run.clone()
                    });
                }
            }
        }
    }

    pub fn prepend(&mut self, run: Run) {
        for picture in &mut self.beside {
            picture.col += run.width();
        }
        self.runs.insert(0, run);
    }

    /// Give every run without a background `bg`, and pad the line to `width`,
    /// so stacked lines read as one solid panel.
    pub fn panel(&mut self, bg: Rgb, width: usize) {
        for run in &mut self.runs {
            run.style.bg.get_or_insert(bg);
        }
        let used = self.width();
        if used < width {
            self.runs.push(Run::decor(
                " ".repeat(width - used),
                Style {
                    bg: Some(bg),
                    ..Style::default()
                },
            ));
        }
    }

    /// What is drawn where. Characters that combine into one glyph, as many
    /// emoji do, come as one cell.
    pub fn cells(&self) -> impl Iterator<Item = Cell<'_>> {
        let mut col = 0;
        self.runs
            .iter()
            .flat_map(|run| run.text.graphemes(true).map(move |text| (run, text)))
            .map(move |(run, text)| {
                let start = col;
                col += display_width(text);
                Cell {
                    text,
                    run,
                    cols: start..col,
                }
            })
    }

    /// The link under display column `col`, if any.
    pub fn link_at(&self, col: usize) -> Option<LinkId> {
        let mut start = 0;
        for run in &self.runs {
            let end = start + run.width();
            if (start..end).contains(&col) {
                return run.link;
            }
            start = end;
        }
        None
    }
}

/// What a [`Figure`] draws.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FigureSource {
    Image {
        src: String,
        size: PictureSize,
    },
    Mermaid(String),
    Math(String),
    /// A title in the theme's heading font, at most `width` cells wide. The
    /// same text is in the lines it covers.
    Heading {
        level: u8,
        text: String,
        width: usize,
    },
}

/// A raster placed in the text flow, sized in cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Figure {
    pub source: FigureSource,
    pub cols: u16,
    pub rows: u16,
}

/// Answers how many cells a figure needs. `None` means "not drawable (yet)",
/// and the composer falls back to text.
pub trait FigureSizes {
    fn cells(&self, source: &FigureSource, max_cols: usize) -> Option<(u16, u16)>;

    /// Why a figure can't be drawn, if someone could fix that.
    fn problem(&self, _source: &FigureSource) -> Option<&str> {
        None
    }
}

/// No graphics: every figure falls back to text.
pub struct NoFigures;

impl FigureSizes for NoFigures {
    fn cells(&self, _source: &FigureSource, _max_cols: usize) -> Option<(u16, u16)> {
        None
    }
}

/// A document laid out at one width.
#[derive(Debug, Clone, Default)]
pub struct LaidOut {
    pub lines: Vec<Line>,
    /// Line range of each top-level block, excluding the spacing around it.
    pub blocks: Vec<Range<usize>>,
    pub figures: Vec<Figure>,
    /// Source text of each code block, for copying.
    pub codes: Vec<String>,
}

impl LaidOut {
    /// The top-level block drawn at `line`, or the last one before it.
    pub fn block_at(&self, line: usize) -> Option<usize> {
        self.blocks
            .iter()
            .enumerate()
            .take_while(|(_, range)| range.start <= line)
            .filter(|(_, range)| !range.is_empty())
            .map(|(idx, _)| idx)
            .last()
    }
}
