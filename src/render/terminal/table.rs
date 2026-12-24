//! Table layout.
//!
//! With color, tables are open: a strong header, one rule, and striped rows
//! instead of a cage of borders. Without usable fills they fall back to full
//! box drawing so rows stay separable.

use super::caps::GlyphTier;
use super::compose::{Composer, fg};
use super::layout::{display_width, spans_width, wrap};
use super::lines::{Line, Run};
use super::model::{Align, Role, Span, TableBlock};
use super::palette::mix;
use super::style::Style;

const MIN_COL: usize = 3;

/// Words up to this long stay in one piece where a table can choose its width.
/// Longer ones are mostly addresses, which nobody reads letter by letter.
const WORD: usize = 20;

type Cell = Vec<Span>;

/// Lay a table out in `width`. An open one always fills it, so that all blocks
/// of a document end at the same edge.
pub(super) fn render(c: &Composer, table: &TableBlock, width: usize) -> Vec<Line> {
    let mut cols = column_widths(table, cell_width);
    if cols.is_empty() {
        return Vec::new();
    }
    shrink_to_fit(&mut cols, width);

    if c.fills() {
        open_table(c, table, &cols, width)
    } else {
        boxed_table(c, table, &cols)
    }
}

/// Whether every column still has room for its words in `width`.
pub(super) fn wraps_well(table: &TableBlock, width: usize) -> bool {
    let longest_word = |cell: &Cell| {
        let text: String = cell.iter().map(|span| span.text.as_str()).collect();
        let words = text.split_whitespace().map(display_width);
        words.max().unwrap_or(0).min(WORD)
    };
    let cols = column_widths(table, longest_word);
    cols.iter().sum::<usize>() + overhead(cols.len()) <= width
}

/// Whether nothing has to wrap in `width`.
pub(super) fn fits(table: &TableBlock, width: usize) -> bool {
    let cols = column_widths(table, cell_width);
    cols.iter().sum::<usize>() + overhead(cols.len()) <= width
}

fn column_widths(table: &TableBlock, width_of: impl Fn(&Cell) -> usize) -> Vec<usize> {
    let ncols = table
        .aligns
        .len()
        .max(table.header.len())
        .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
    let mut cols = vec![MIN_COL; ncols];
    for row in std::iter::once(&table.header).chain(&table.rows) {
        for (col, cell) in cols.iter_mut().zip(row) {
            *col = (*col).max(width_of(cell));
        }
    }
    cols
}

/// What the padding and borders of a table with that many columns take.
fn overhead(ncols: usize) -> usize {
    ncols * 3 + 1
}

fn open_table(c: &Composer, table: &TableBlock, cols: &[usize], width: usize) -> Vec<Line> {
    let p = *c.palette();
    let needed = cols.iter().sum::<usize>() + cols.len() * 2 + (cols.len() - 1);
    let total = needed.max(width);
    let rule = |glyph: &str, color| Line::of(vec![Run::decor(glyph.repeat(total), fg(color))]);
    let gap = Run::decor(" ", Style::default());
    let mut out = Vec::new();

    if !table.header.is_empty() {
        out.extend(row_lines(
            c,
            &header_cells(table),
            cols,
            &table.aligns,
            &gap,
        ));
        out.push(rule(c.glyphs().heavy_rule(), mix(p.page, p.accent, 0.6)));
    }
    for (idx, row) in table.rows.iter().enumerate() {
        let mut lines = row_lines(c, row, cols, &table.aligns, &gap);
        if idx % 2 == 1 {
            for line in &mut lines {
                line.panel(p.stripe, total);
            }
        }
        out.extend(lines);
    }
    out.push(rule(c.glyphs().rule(), p.faint));
    out
}

fn boxed_table(c: &Composer, table: &TableBlock, cols: &[usize]) -> Vec<Line> {
    let ascii = c.glyphs().tier() == GlyphTier::Ascii;
    let [h, v] = if ascii {
        ["-", "|"]
    } else {
        ["\u{2500}", "\u{2502}"]
    };
    let border = fg(c.palette().faint);
    let rule = |left: &str, mid: &str, right: &str| {
        let segments: Vec<String> = cols.iter().map(|w| h.repeat(w + 2)).collect();
        let joints = if ascii { ["+"; 3] } else { [left, mid, right] };
        Line::of(vec![Run::decor(
            format!("{}{}{}", joints[0], segments.join(joints[1]), joints[2]),
            border,
        )])
    };
    let bar = Run::decor(v, border);
    let framed = |cells: &[Cell]| {
        let mut lines = row_lines(c, cells, cols, &table.aligns, &bar);
        for line in &mut lines {
            line.prepend(bar.clone());
            line.runs.push(bar.clone());
        }
        lines
    };

    let mut out = vec![rule("\u{250c}", "\u{252c}", "\u{2510}")];
    if !table.header.is_empty() {
        out.extend(framed(&header_cells(table)));
        out.push(rule("\u{251c}", "\u{253c}", "\u{2524}"));
    }
    for row in &table.rows {
        out.extend(framed(row));
    }
    out.push(rule("\u{2514}", "\u{2534}", "\u{2518}"));
    out
}

/// Header cells read as headings: accent colored and bold.
fn header_cells(table: &TableBlock) -> Vec<Cell> {
    table
        .header
        .iter()
        .map(|cell| {
            cell.iter()
                .map(|span| Span {
                    mods: span.mods.with_bold(),
                    role: if span.role == Role::Body {
                        Role::Heading(2)
                    } else {
                        span.role
                    },
                    ..span.clone()
                })
                .collect()
        })
        .collect()
}

/// One table row as terminal lines, each cell padded by a space on both sides
/// and `separator` between cells.
fn row_lines(
    c: &Composer,
    cells: &[Cell],
    cols: &[usize],
    aligns: &[Align],
    separator: &Run,
) -> Vec<Line> {
    let wrapped: Vec<Vec<Vec<Span>>> = cols
        .iter()
        .enumerate()
        .map(|(idx, width)| {
            wrap(cells.get(idx).map_or(&[], Vec::as_slice), *width, true)
                .into_iter()
                .map(|line| line.spans)
                .collect()
        })
        .collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    (0..height)
        .map(|row| {
            let mut runs = Vec::new();
            for (idx, width) in cols.iter().enumerate() {
                if idx > 0 {
                    runs.push(separator.clone());
                }
                let spans = wrapped[idx].get(row).map_or(&[][..], Vec::as_slice);
                let slack = width.saturating_sub(spans_width(spans));
                let left = match aligns.get(idx) {
                    Some(Align::Right) => slack,
                    Some(Align::Center) => slack / 2,
                    _ => 0,
                };
                runs.push(Run::decor(" ".repeat(left + 1), Style::default()));
                runs.extend(c.runs(spans));
                runs.push(Run::decor(" ".repeat(slack - left + 1), Style::default()));
            }
            Line::of(runs)
        })
        .collect()
}

/// Narrow the widest columns first until the table fits `width`.
fn shrink_to_fit(cols: &mut [usize], width: usize) {
    let budget = width.saturating_sub(overhead(cols.len()));
    narrow(&mut cols.iter_mut().collect::<Vec<_>>(), budget);
}

/// Take from the widest columns until all of them fit into `budget`.
fn narrow(cols: &mut [&mut usize], budget: usize) {
    let mut total: usize = cols.iter().map(|col| **col).sum();
    while total > budget.max(cols.len() * MIN_COL) {
        let Some(widest) = cols.iter_mut().filter(|col| ***col > MIN_COL).max() else {
            break;
        };
        **widest -= 1;
        total -= 1;
    }
}

/// The widest line of a cell.
fn cell_width(cell: &Cell) -> usize {
    let mut widest = 0;
    let mut width = 0;
    for span in cell {
        for (idx, part) in span.text.split('\n').enumerate() {
            if idx > 0 {
                width = 0;
            }
            width += display_width(part);
            widest = widest.max(width);
        }
    }
    widest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_keeps_minimum() {
        let mut cols = vec![30, 30, 30];
        shrink_to_fit(&mut cols, 20);
        assert!(cols.iter().all(|&w| w >= MIN_COL));
    }

    #[test]
    fn no_shrink_when_fits() {
        let mut cols = vec![5, 5];
        shrink_to_fit(&mut cols, 80);
        assert_eq!(cols, vec![5, 5]);
    }

    #[test]
    fn a_cell_is_as_wide_as_its_widest_line() {
        let cell = vec![
            Span::body("one\ntwo "),
            Span::body("three\n"),
            Span::body("4"),
        ];
        assert_eq!(cell_width(&cell), 9);
    }

    #[test]
    fn a_table_leaves_the_text_column_only_for_its_words() {
        let table = |cells: &[&str]| TableBlock {
            header: Vec::new(),
            rows: vec![cells.iter().map(|text| vec![Span::body(*text)]).collect()],
            aligns: vec![Align::None; cells.len()],
        };
        let prose = "a long sentence that can wrap wherever it likes ".repeat(4);
        assert!(wraps_well(&table(&["Name", &prose]), 60));
        assert!(!fits(&table(&["Name", &prose]), 60));
        let address = format!("https://example.com/{}", "path/".repeat(20));
        assert!(wraps_well(&table(&["Name", &address]), 60));
        assert!(!wraps_well(&table(&["somewhat-long-words"; 5]), 60));
    }

    #[test]
    fn shrink_takes_from_the_widest_column_first() {
        let mut cols = vec![10, 60];
        shrink_to_fit(&mut cols, 47);
        assert_eq!(cols, vec![10, 30]);
    }
}
