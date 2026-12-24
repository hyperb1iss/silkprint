//! Lay a [`RenderedDoc`] out as styled lines at a given width.
//!
//! This is where terminal typography lives: the reading column, vertical
//! rhythm, code panels, tinted callouts, and figure placement. Output is
//! [`LaidOut`], which both the one-shot ANSI path and the TUI draw from.

use std::collections::BTreeMap;

use crate::render::image::{self, PictureSize};
use crate::theme::ResolvedTheme;

use super::caps::{ColorTier, GlyphTier};
use super::glyphs::Glyphs;
use super::layout::{display_width, sanitize, spans_width, split_wide, truncate, wrap};
use super::lines::{Figure, FigureSizes, FigureSource, LaidOut, Line, NoFigures, Run, Tag};
use super::model::{
    AlertKind, Block, DescriptionItem, ItemMarker, ListItem, Mods, RenderedDoc, Rgb, Role, Span,
    TableBlock,
};
use super::palette::{Palette, mix, readable};
use super::style::{ContentStyleResolver, Style};

/// Default reading measure in columns. Past roughly this many the eye loses
/// the start of the next line.
pub const DEFAULT_MEASURE: usize = 92;
const MIN_WIDTH: usize = 20;

/// Where the reading column sits when the pane is wider than the measure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Left,
    Center,
}

/// Everything layout depends on besides the document and theme.
pub struct ComposeOptions<'a> {
    /// Full pane width in cells.
    pub width: usize,
    /// Everything keeps to this width, except for diagrams and for tables with
    /// too many columns.
    pub measure: usize,
    pub column: Column,
    pub color: ColorTier,
    pub glyphs: Glyphs,
    pub figures: &'a dyn FigureSizes,
    /// Open/closed overrides for top-level details blocks and heading
    /// sections, keyed by block index. `false` means folded.
    pub folds: &'a BTreeMap<usize, bool>,
    /// Split words wider than the column instead of letting them overflow.
    pub split_words: bool,
}

static NO_FOLDS: BTreeMap<usize, bool> = BTreeMap::new();

impl ComposeOptions<'_> {
    /// Options for one-shot output: left aligned, text only.
    pub fn one_shot(width: usize, color: ColorTier, glyphs: Glyphs) -> Self {
        Self {
            width,
            measure: DEFAULT_MEASURE,
            column: Column::Left,
            color,
            glyphs,
            figures: &NoFigures,
            folds: &NO_FOLDS,
            split_words: false,
        }
    }
}

/// Lay the document out.
pub fn compose(doc: &RenderedDoc, theme: &ResolvedTheme, options: &ComposeOptions) -> LaidOut {
    let resolver = ContentStyleResolver::new(theme);
    let mut composer = Composer {
        palette: *resolver.palette(),
        resolver,
        options,
        out: LaidOut::default(),
        depth: 0,
        tinted: false,
    };
    composer.document(doc);
    composer.out
}

/// Lay source text out as numbered lines. Each source line is its own block,
/// so positions translate directly to line numbers.
pub fn compose_source(
    code: &[Vec<Span>],
    theme: &ResolvedTheme,
    options: &ComposeOptions,
) -> LaidOut {
    let resolver = ContentStyleResolver::new(theme);
    let mut composer = Composer {
        palette: *resolver.palette(),
        resolver,
        options,
        out: LaidOut::default(),
        depth: 0,
        tinted: false,
    };
    let digits = code.len().max(1).to_string().len();
    let number = fg(composer.palette.muted);
    let gutter = digits + 4;
    let width = options.width.saturating_sub(gutter + 1).max(MIN_WIDTH);
    for (idx, source) in code.iter().enumerate() {
        let start = composer.out.lines.len();
        for (row, mut line) in composer.code_lines(source, width).into_iter().enumerate() {
            let label = if row == 0 {
                format!("{:>width$}  ", idx + 1, width = digits + 2)
            } else {
                " ".repeat(gutter)
            };
            line.prepend(Run::decor(label, number));
            composer.out.lines.push(line);
        }
        let end = composer.out.lines.len();
        composer.out.blocks.push(start..end);
    }
    composer.out
}

pub(super) struct Composer<'a> {
    resolver: ContentStyleResolver<'a>,
    palette: Palette,
    options: &'a ComposeOptions<'a>,
    out: LaidOut,
    /// List nesting, for bullet shapes.
    depth: usize,
    /// Inside a block with its own background.
    tinted: bool,
}

impl Composer<'_> {
    pub(super) fn palette(&self) -> &Palette {
        &self.palette
    }

    pub(super) fn glyphs(&self) -> Glyphs {
        self.options.glyphs
    }

    /// Whether background fills are worth drawing.
    pub(super) fn fills(&self) -> bool {
        matches!(
            self.options.color,
            ColorTier::TrueColor | ColorTier::Ansi256
        )
    }

    /// The reader centers its column; one-shot output starts at the left.
    fn on_screen(&self) -> bool {
        self.options.column == Column::Center
    }

    // ─── Document flow ───────────────────────────────────────────

    fn document(&mut self, doc: &RenderedDoc) {
        let margin = 2;
        let wide = self.options.width.saturating_sub(margin * 2).max(MIN_WIDTH);
        let measure = wide.min(self.options.measure.max(MIN_WIDTH));
        // On screen, the first line needs air above it. Piped output doesn't.
        if self.on_screen() && !doc.blocks.is_empty() {
            self.out.lines.push(Line::blank());
        }
        // Tables stay in the column of the text, so that a page has two edges and
        // not as many as it has tables. A spreadsheet has no text to line up with.
        let is_sheet = doc.blocks.iter().all(|it| matches!(it, Block::Table(_)));
        let mut previous: Option<(&Block, bool)> = None;
        let mut hidden_below: Option<u8> = None;

        for (idx, block) in doc.blocks.iter().enumerate() {
            let heading = matches!(block.uncentered(), Block::Heading { .. });
            if let (Some(level), Block::Heading { level: this, .. }) =
                (hidden_below, block.uncentered())
                && *this <= level
            {
                hidden_below = None;
            }
            let at = self.out.lines.len();
            if hidden_below.is_some() {
                self.out.blocks.push(at..at);
                continue;
            }
            let fold = self.options.folds.get(&idx).copied();
            let breakout = match block {
                Block::Table(table) if is_sheet => !super::table::fits(table, measure),
                Block::Table(table) => !super::table::wraps_well(table, measure),
                Block::CodeBlock { lang, .. } => lang.as_deref() == Some("mermaid"),
                _ => false,
            };
            let mut lines = match (block.uncentered(), fold) {
                (Block::Heading { level, spans, .. }, Some(false)) => {
                    hidden_below = Some(*level);
                    self.folded_heading(*level, spans, measure)
                }
                (
                    Block::Details {
                        summary,
                        body,
                        open,
                    },
                    fold,
                ) => {
                    // Nothing on a printed page can be unfolded.
                    let open = fold.unwrap_or(*open) || !self.on_screen();
                    self.details(summary, body, open, measure)
                }
                _ => self.block(block, if breakout { wide } else { measure }),
            };
            if lines.is_empty() {
                self.out.blocks.push(at..at);
                continue;
            }

            let folded = fold == Some(false) && heading;
            let space = previous.map_or(0, |(prev, prev_folded)| match (prev_folded, heading) {
                // Folded sections stack up into a table of contents.
                (true, true) => usize::from(!folded),
                (true, _) => 1,
                (false, _) => gap(prev, block),
            });
            for _ in 0..space {
                self.out.lines.push(Line::blank());
            }
            let used = lines.iter().map(|l| self.line_width(l)).max().unwrap_or(0);
            let column = if used > measure { used } else { measure };
            let pad = match self.options.column {
                Column::Left => margin,
                Column::Center => margin + wide.saturating_sub(column) / 2,
            };
            for line in &mut lines {
                if !line.runs.is_empty() || line.tag != Tag::None {
                    line.prepend(Run::decor(" ".repeat(pad), Style::default()));
                }
            }
            let start = self.out.lines.len();
            self.out.lines.extend(lines);
            self.out.blocks.push(start..self.out.lines.len());
            previous = Some((block, folded));
        }
    }

    fn line_width(&self, line: &Line) -> usize {
        match line.tag {
            Tag::Figure { id, .. } => {
                let cols = usize::from(self.out.figures[id].cols);
                line.width().max(line.indent() + cols)
            }
            _ => line.width(),
        }
    }

    pub(super) fn blocks(&mut self, blocks: &[Block], width: usize) -> Vec<Line> {
        self.stack(blocks, width, 1)
    }

    /// Lay out blocks one after another with at most `space` lines between.
    fn stack(&mut self, blocks: &[Block], width: usize, space: usize) -> Vec<Line> {
        let mut out: Vec<Line> = Vec::new();
        let mut previous: Option<&Block> = None;
        for block in blocks {
            let lines = self.block(block, width);
            if lines.is_empty() {
                continue;
            }
            if let Some(prev) = previous {
                out.extend((0..gap(prev, block).min(space)).map(|_| Line::blank()));
            }
            out.extend(lines);
            previous = Some(block);
        }
        out
    }

    fn block(&mut self, block: &Block, width: usize) -> Vec<Line> {
        match block {
            Block::Heading { level, spans, .. } => self.heading(*level, spans, width),
            Block::Paragraph(spans) => self.text(spans, width),
            Block::CodeBlock { lang, lines } => self.code(lang.as_deref(), lines, width),
            Block::Quote(inner) => self.quote(inner, width),
            Block::Center(inner) => self.center(inner, width),
            Block::List(list) => self.list(&list.items, list.tight, width),
            Block::Table(table) => self.table(table, width),
            Block::Alert { kind, title, body } => self.alert(*kind, title, body, width),
            // Folds inside folds stay open: only top-level ones can be toggled.
            Block::Details { summary, body, .. } => self.details(summary, body, true, width),
            Block::Image { src, alt, size } => self.image(src, alt, *size, width),
            Block::Rule => vec![self.rule(width)],
            Block::Math { source, display } => self.math(source, *display, width),
            Block::DescriptionList(items) => self.description_list(items, width),
            Block::FieldStack(lines) => lines
                .iter()
                .flat_map(|line| self.text(line, width))
                .collect(),
        }
    }

    // ─── Inline text ─────────────────────────────────────────────

    /// Wrap spans to `width` as lines of styled runs.
    fn text(&self, spans: &[Span], width: usize) -> Vec<Line> {
        self.lines(&unicode_math(spans), width)
    }

    fn lines(&self, spans: &[Span], width: usize) -> Vec<Line> {
        wrap(spans, width, self.options.split_words)
            .into_iter()
            .map(|wrapped| Line {
                runs: self.runs(&wrapped.spans),
                tag: Tag::None,
                glue: wrapped.glue,
                ..Line::default()
            })
            .collect()
    }

    pub(super) fn runs(&self, spans: &[Span]) -> Vec<Run> {
        spans
            .iter()
            .map(|span| {
                Run::text(
                    sanitize(&span.text).into_owned(),
                    self.resolver.resolve(span.role, span.mods),
                    span.link,
                )
            })
            .collect()
    }

    // ─── Headings ────────────────────────────────────────────────

    fn heading(&mut self, level: u8, spans: &[Span], width: usize) -> Vec<Line> {
        let mut lines = self.text(spans, width);
        if !self.tinted && spans.iter().all(|span| span.link.is_none()) {
            let source = FigureSource::Heading {
                level,
                text: spans.iter().map(|s| sanitize(&s.text)).collect(),
                width,
            };
            if let Some(mut figure) = self.figure(source, width)
                && figure.len() >= lines.len()
            {
                for (row, line) in figure.iter_mut().zip(lines) {
                    row.runs = line.runs;
                    row.glue = line.glue;
                }
                lines = figure;
            }
        }
        match level {
            1 => lines.push(self.gradient_rule(width)),
            2 => lines.push(
                self.colored_rule(width, mix(self.palette.page, self.palette.heading(2), 0.35)),
            ),
            _ => {}
        }
        lines
    }

    fn folded_heading(&mut self, level: u8, spans: &[Span], width: usize) -> Vec<Line> {
        let mut lines = self.text(spans, width.saturating_sub(2));
        if let Some(first) = lines.first_mut() {
            first.prepend(Run::decor(
                format!("{} ", self.glyphs().fold(false)),
                fg(self.palette.heading(level)),
            ));
        }
        if let Some(last) = lines.last_mut() {
            last.runs.push(Run::decor(
                format!(" {}", self.glyphs().ellipsis()),
                fg(self.palette.muted),
            ));
        }
        lines
    }

    /// The rule under a document title, accent to accent.
    fn gradient_rule(&self, width: usize) -> Line {
        let glyph = self.glyphs().heavy_rule();
        let (from, to) = (self.palette.heading(1), self.palette.heading(2));
        if self.options.color != ColorTier::TrueColor {
            return Line::of(vec![Run::decor(glyph.repeat(width), fg(from))]);
        }
        let steps = width.clamp(1, 48);
        let last = u32::try_from(steps.saturating_sub(1).max(1)).unwrap_or(1);
        let runs = (0..steps)
            .map(|step| {
                let t = f64::from(u32::try_from(step).unwrap_or(0)) / f64::from(last);
                let cells = (step + 1) * width / steps - step * width / steps;
                Run::decor(glyph.repeat(cells), fg(mix(from, to, t)))
            })
            .collect();
        Line::of(runs)
    }

    fn colored_rule(&self, width: usize, color: Rgb) -> Line {
        Line::of(vec![Run::decor(
            self.glyphs().rule().repeat(width.max(1)),
            fg(color),
        )])
    }

    fn rule(&self, width: usize) -> Line {
        self.colored_rule(width, self.palette.faint)
    }

    // ─── Code ────────────────────────────────────────────────────

    fn code(&mut self, lang: Option<&str>, lines: &[Vec<Span>], width: usize) -> Vec<Line> {
        let source = plain_source(lines);
        let mut problem = None;
        if lang == Some("mermaid") {
            let diagram = FigureSource::Mermaid(source.clone());
            problem = self.options.figures.problem(&diagram).map(sanitize);
            if let Some(figure) = self.figure(diagram, width) {
                return figure;
            }
        }
        let width = width.min(self.options.measure.max(MIN_WIDTH));
        let id = self.out.codes.len();
        self.out.codes.push(source);
        let label = lang.filter(|l| !l.is_empty()).map(|lang| {
            let icon = self.glyphs().language(lang);
            let lang = sanitize(lang);
            if icon.is_empty() {
                lang.into_owned()
            } else {
                format!("{icon} {lang}")
            }
        });

        let mut out = if self.fills() {
            self.code_panel(label, lines, width)
        } else {
            self.code_bar(label, lines, width)
        };
        for line in &mut out {
            line.tag = Tag::Code { id };
        }
        if let Some(problem) = problem {
            let note = truncate(
                &format!("can't draw this: {problem}"),
                width,
                self.glyphs().ellipsis(),
            );
            let color = readable(self.palette.alert(AlertKind::Caution), self.palette.page);
            out.push(Line::of(vec![Run::decor(note, fg(color))]));
        }
        out
    }

    /// Code on a filled panel, capped with half-block edges.
    fn code_panel(&self, label: Option<String>, lines: &[Vec<Span>], width: usize) -> Vec<Line> {
        let bg = self.palette.panel;
        let edge = |glyph: &str, cells: usize| Run::decor(glyph.repeat(cells), fg(bg));
        let half = self.glyphs().tier() != GlyphTier::Ascii;
        let mut out = Vec::with_capacity(lines.len() + 2);

        let label_w = label.as_deref().map_or(0, display_width);
        if let Some(label) = label.filter(|_| label_w + 4 <= width) {
            let mut head = Line::of(vec![
                Run::decor(" ".repeat(width - label_w - 2), Style::default()),
                Run::decor(label, fg(mix(bg, self.palette.accent, 0.75))),
            ]);
            head.panel(bg, width);
            out.push(head);
        } else if half {
            out.push(Line::of(vec![edge("\u{2584}", width)]));
        }
        for code in lines {
            for mut line in self.code_lines(code, width.saturating_sub(4)) {
                line.prepend(Run::decor("  ", Style::default()));
                line.panel(bg, width);
                out.push(line);
            }
        }
        if half {
            out.push(Line::of(vec![edge("\u{2580}", width)]));
        }
        out
    }

    /// Code behind an accent bar, for terminals without usable fills.
    fn code_bar(&self, label: Option<String>, lines: &[Vec<Span>], width: usize) -> Vec<Line> {
        let accent = fg(self.palette.accent);
        let mut out: Vec<Line> = label
            .map(|label| truncate(&label, width, self.glyphs().ellipsis()))
            .map(|label| Line::of(vec![Run::decor(label, accent)]))
            .into_iter()
            .collect();
        for code in lines {
            for mut line in self.code_lines(code, width.saturating_sub(2)) {
                line.prepend(Run::decor(
                    format!("{} ", self.glyphs().quote_bar()),
                    accent,
                ));
                out.push(line);
            }
        }
        out
    }

    /// One source line of code, continued under a marker when it's too wide.
    fn code_lines(&self, code: &[Span], width: usize) -> Vec<Line> {
        let code: Vec<Span> = code
            .iter()
            .map(|span| Span {
                text: span.text.replace('\t', "    "),
                ..span.clone()
            })
            .collect();
        if !self.options.split_words || spans_width(&code) <= width {
            return vec![Line::of(self.runs(&code))];
        }
        let marker = format!("{} ", self.glyphs().wrap());
        split_wide(&code, width.saturating_sub(display_width(&marker)))
            .iter()
            .enumerate()
            .map(|(idx, chunk)| {
                let mut line = Line::of(self.runs(chunk));
                if idx > 0 {
                    line.glue = Some("");
                    line.prepend(Run::decor(marker.clone(), fg(self.palette.muted)));
                }
                line
            })
            .collect()
    }

    // ─── Containers ──────────────────────────────────────────────

    fn quote(&mut self, inner: &[Block], width: usize) -> Vec<Line> {
        let bar = self.bar(self.palette.accent2);
        let mut lines = self.blocks(&quoted(inner), width.saturating_sub(bar.width()));
        for line in &mut lines {
            line.prepend(bar.clone());
        }
        lines
    }

    fn bar(&self, color: Rgb) -> Run {
        Run::decor(format!("{} ", self.glyphs().quote_bar()), fg(color))
    }

    fn alert(&mut self, kind: AlertKind, title: &str, body: &[Block], width: usize) -> Vec<Line> {
        let color = self.palette.alert(kind);
        let label = Glyphs::alert_label(kind);
        let strong = Style {
            bold: true,
            ..fg(color)
        };
        let mut head = vec![
            Run::decor(format!("{} ", self.glyphs().alert(kind)), strong),
            Run::text(label, strong, None),
        ];
        let bar = self.bar(color);
        let inset = bar.width() + 2;
        let mut lines = if title.eq_ignore_ascii_case(label) {
            vec![Line::of(head)]
        } else {
            head.push(Run::decor("  ", Style::default()));
            let bold = Mods {
                bold: true,
                ..Mods::default()
            };
            let title = Span::new(title, Role::Body, bold);
            self.beside(head, &[title], width.saturating_sub(inset))
        };
        let outer = std::mem::replace(&mut self.tinted, true);
        lines.extend(self.blocks(body, width.saturating_sub(inset)));
        self.tinted = outer;
        for line in &mut lines {
            line.prepend(bar.clone());
        }
        if self.options.color == ColorTier::TrueColor {
            let bg = self.palette.tint(color);
            for line in &mut lines {
                if line.figures().next().is_none() {
                    line.panel(bg, width);
                }
            }
        }
        lines
    }

    /// Center text line by line, and everything else as one piece so lists
    /// and code keep their left edge.
    fn center(&mut self, inner: &[Block], width: usize) -> Vec<Line> {
        let mut lines = self.blocks(inner, width);
        let widths: Vec<usize> = lines.iter().map(|line| self.line_width(line)).collect();
        let widest = widths.iter().copied().max().unwrap_or(0);
        let whole = matches!(
            inner,
            [Block::List(_)
                | Block::Table(_)
                | Block::CodeBlock { .. }
                | Block::Quote(_)
                | Block::Alert { .. }]
        );
        for (line, used) in lines.iter_mut().zip(widths) {
            let slack = width.saturating_sub(if whole { widest } else { used });
            if used > 0 && slack > 1 {
                line.prepend(Run::decor(" ".repeat(slack / 2), Style::default()));
            }
        }
        lines
    }

    fn details(&mut self, summary: &[Span], body: &[Block], open: bool, width: usize) -> Vec<Line> {
        let fallback = [Span::body("Details")];
        let summary = if summary.is_empty() {
            &fallback
        } else {
            summary
        };
        let mut lines = self.text(summary, width.saturating_sub(2));
        for (idx, line) in lines.iter_mut().enumerate() {
            let marker = if idx == 0 {
                format!("{} ", self.glyphs().fold(open))
            } else {
                "  ".to_string()
            };
            line.prepend(Run::decor(marker, fg(self.palette.accent)));
        }
        if open {
            let mut inner = self.blocks(body, width.saturating_sub(2));
            indent(&mut inner, 2);
            lines.extend(inner);
        }
        lines
    }

    // ─── Lists ───────────────────────────────────────────────────

    fn list(&mut self, items: &[ListItem], tight: bool, width: usize) -> Vec<Line> {
        let bullet = self.glyphs().bullet(self.depth);
        let number_w = items
            .iter()
            .filter_map(|item| match item.marker {
                ItemMarker::Ordered(n) => Some(n.to_string().len()),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.depth += 1;
        let mut out: Vec<Line> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            if !tight && idx > 0 {
                out.push(Line::blank());
            }
            let marker = self.marker(item.marker, bullet, number_w);
            let hang = marker.width();
            let mut lines = self.stack(
                &item.blocks,
                width.saturating_sub(hang),
                usize::from(!tight),
            );
            if lines.is_empty() {
                lines.push(Line::blank());
            }
            if item.marker == ItemMarker::Task(true) {
                for run in lines.iter_mut().flat_map(|line| &mut line.runs) {
                    run.style.fg = Some(self.palette.muted);
                }
            }
            for (row, line) in lines.iter_mut().enumerate() {
                if row == 0 {
                    line.prepend(marker.clone());
                } else if !line.runs.is_empty() || line.tag != Tag::None {
                    line.prepend(Run::decor(" ".repeat(hang), Style::default()));
                }
            }
            out.extend(lines);
        }
        self.depth -= 1;
        out
    }

    fn marker(&self, marker: ItemMarker, bullet: &str, number_w: usize) -> Run {
        let accent = fg(self.palette.accent);
        match marker {
            ItemMarker::Bullet => Run::decor(format!("{bullet} "), accent),
            ItemMarker::Ordered(n) => Run::decor(
                format!("{n:>number_w$}. "),
                Style {
                    bold: true,
                    ..accent
                },
            ),
            ItemMarker::Task(done) => {
                let color = if done {
                    self.palette.alert(AlertKind::Tip)
                } else {
                    self.palette.muted
                };
                Run::decor(format!("{} ", self.glyphs().task(done)), fg(color))
            }
        }
    }

    fn description_list(&mut self, items: &[DescriptionItem], width: usize) -> Vec<Line> {
        let mut out = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            if idx > 0 {
                out.push(Line::blank());
            }
            let term: Vec<Span> = item
                .term
                .iter()
                .map(|span| Span {
                    role: Role::Heading(3),
                    ..span.clone()
                })
                .collect();
            out.extend(self.text(&term, width));
            let mut details = self.blocks(&item.details, width.saturating_sub(2));
            indent(&mut details, 2);
            out.extend(details);
        }
        out
    }

    // ─── Tables, math, figures ───────────────────────────────────

    fn table(&mut self, table: &TableBlock, width: usize) -> Vec<Line> {
        let row = |cells: &[Vec<Span>]| cells.iter().map(|cell| unicode_math(cell)).collect();
        let mut pictures = table.pictures.clone();
        for picture in pictures.values_mut() {
            picture.caption = unicode_math(&picture.caption);
        }
        let table = TableBlock {
            pictures,
            header: row(&table.header),
            rows: table.rows.iter().map(|cells| row(cells)).collect(),
            ..table.clone()
        };
        super::table::render(self, &table, width)
    }

    fn math(&mut self, source: &str, display: bool, width: usize) -> Vec<Line> {
        if !display {
            return self.text(&[Span::new(source, Role::Math, Mods::default())], width);
        }
        if let Some(mut figure) = self.figure(FigureSource::Math(source.to_string()), width) {
            for line in &mut figure {
                let used = self.line_width(line);
                line.prepend(Run::decor(
                    " ".repeat(width.saturating_sub(used) / 2),
                    Style::default(),
                ));
            }
            return figure;
        }
        let mut lines: Vec<Line> = super::mathunicode::render_display(source)
            .into_iter()
            .flat_map(|text| {
                let line = [Span::new(text, Role::Math, Mods::default())];
                self.lines(&line, width.saturating_sub(4))
            })
            .collect();
        indent(&mut lines, 4);
        lines
    }

    fn image(&mut self, src: &str, alt: &Span, size: PictureSize, width: usize) -> Vec<Line> {
        let source = FigureSource::Image {
            src: src.to_string(),
            size,
        };
        if let Some(mut figure) = self.figure(source, width) {
            if alt.link.is_some() {
                // Blank cells under the picture, to click on.
                for line in &mut figure {
                    let blank = " ".repeat(self.line_width(line));
                    line.runs.push(Run {
                        link: alt.link,
                        ..Run::decor(blank, Style::default())
                    });
                }
            }
            return figure;
        }
        let italic = Mods {
            italic: true,
            ..Mods::default()
        };
        let label = Span {
            link: alt.link,
            ..Span::new(image::label(&alt.text, src), Role::Muted, italic)
        };
        let icon = Run::decor(
            format!("{} ", self.glyphs().image()),
            fg(self.palette.accent),
        );
        self.beside(vec![icon], &[label], width)
    }

    /// Text to the right of `head`, on as many lines as it takes.
    fn beside(&self, head: Vec<Run>, text: &[Span], width: usize) -> Vec<Line> {
        let head = Line::of(head);
        let inset = head.width();
        let mut lines = self.lines(text, width.saturating_sub(inset).max(1));
        if let Some((first, rest)) = lines.split_first_mut() {
            first.runs.splice(..0, head.runs);
            indent(rest, inset);
        } else {
            lines.push(head);
        }
        lines
    }

    /// Reserve rows for a raster, or `None` when it can't be drawn.
    fn figure(&mut self, source: FigureSource, max_cols: usize) -> Option<Vec<Line>> {
        let id = self.reserve(source, max_cols)?;
        Some(
            (0..self.out.figures[id].rows)
                .map(|row| Line {
                    runs: Vec::new(),
                    tag: Tag::Figure { id, row },
                    ..Line::default()
                })
                .collect(),
        )
    }

    /// Announce a raster at the size it will have, or `None` when it can't be
    /// drawn. The caller leaves room for it.
    pub(super) fn reserve(&mut self, source: FigureSource, max_cols: usize) -> Option<usize> {
        let (cols, rows) = self.options.figures.cells(&source, max_cols)?;
        self.out.figures.push(Figure { source, cols, rows });
        Some(self.out.figures.len() - 1)
    }

    pub(super) fn cells_of(&self, id: usize) -> (usize, usize) {
        let figure = &self.out.figures[id];
        (usize::from(figure.cols), usize::from(figure.rows))
    }
}

// ─── Free helpers ────────────────────────────────────────────────

/// Blank lines between two neighbouring blocks. Headings sit close to what
/// they introduce and far from what they follow.
fn gap(previous: &Block, next: &Block) -> usize {
    match (previous.uncentered(), next.uncentered()) {
        (_, Block::Heading { level: 1 | 2, .. }) => 2,
        (Block::Heading { level: 3.., .. }, _) => 0,
        _ => 1,
    }
}

pub(super) fn fg(color: Rgb) -> Style {
    Style {
        fg: Some(color),
        ..Style::default()
    }
}

fn indent(lines: &mut [Line], cells: usize) {
    for line in lines {
        if !line.runs.is_empty() || line.tag != Tag::None {
            line.prepend(Run::decor(" ".repeat(cells), Style::default()));
        }
    }
}

/// Body text inside a quote takes the quote role.
fn quoted(blocks: &[Block]) -> Vec<Block> {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(spans) => Block::Paragraph(
                spans
                    .iter()
                    .map(|span| Span {
                        role: if span.role == Role::Body {
                            Role::Quote
                        } else {
                            span.role
                        },
                        ..span.clone()
                    })
                    .collect(),
            ),
            other => other.clone(),
        })
        .collect()
}

pub(super) fn plain_source(lines: &[Vec<Span>]) -> String {
    lines
        .iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn unicode_math(spans: &[Span]) -> Vec<Span> {
    spans
        .iter()
        .map(|span| {
            if span.role == Role::Math {
                Span {
                    text: super::mathunicode::render_inline(&span.text),
                    ..span.clone()
                }
            } else {
                span.clone()
            }
        })
        .collect()
}
