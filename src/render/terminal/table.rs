//! Table layout.
//!
//! With color, tables are open: a strong header, one rule, and striped rows
//! instead of a cage of borders. Without usable fills they fall back to full
//! box drawing so rows stay separable.

use super::caps::GlyphTier;
use super::compose::{Composer, fg};
use super::layout::{spans_width, wrap};
use super::lines::{Line, Run};
use super::model::{Align, Role, Span, TableBlock};
use super::palette::mix;
use super::style::Style;

const MIN_COL: usize = 3;

type Cell = Vec<Span>;

pub(super) fn render(c: &Composer, table: &TableBlock, width: usize) -> Vec<Line> {
    let ncols = table
        .aligns
        .len()
        .max(table.header.len())
        .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
    if ncols == 0 {
        return Vec::new();
    }

    let mut cols = vec![MIN_COL; ncols];
    for row in std::iter::once(&table.header).chain(&table.rows) {
        for (col, cell) in cols.iter_mut().zip(row) {
            *col = (*col).max(spans_width(cell));
        }
    }
    shrink_to_fit(&mut cols, width);

    if c.fills() {
        open_table(c, table, &cols)
    } else {
        boxed_table(c, table, &cols)
    }
}

fn open_table(c: &Composer, table: &TableBlock, cols: &[usize]) -> Vec<Line> {
    let p = *c.palette();
    let total = cols.iter().sum::<usize>() + cols.len() * 2 + (cols.len() - 1);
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
    let overhead = cols.len() * 3 + 1;
    let budget = width.saturating_sub(overhead).max(cols.len() * MIN_COL);
    let mut total: usize = cols.iter().sum();
    while total > budget {
        let Some(widest) = cols.iter_mut().filter(|w| **w > MIN_COL).max() else {
            break;
        };
        *widest -= 1;
        total -= 1;
    }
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
    fn shrink_takes_from_the_widest_column_first() {
        let mut cols = vec![10, 60];
        shrink_to_fit(&mut cols, 47);
        assert_eq!(cols, vec![10, 30]);
    }
}
