//! Table layout.
//!
//! With color, tables are open: a strong header, one rule, and striped rows
//! instead of a cage of borders. Without usable fills they fall back to full
//! box drawing so rows stay separable.

use std::collections::BTreeMap;

use super::caps::GlyphTier;
use super::compose::{Composer, fg};
use super::layout::{display_width, spans_width, widest_piece, wrap};
use super::lines::{Beside, FigureSource, Line, Run};
use super::model::{Align, Role, Span, TableBlock};
use super::palette::mix;
use super::style::Style;

const MIN_COL: usize = 3;

/// Words up to this long stay in one piece if there is room. Longer ones are
/// mostly keys and checksums, which nobody reads letter by letter.
const WORD: usize = 40;

type Cell = Vec<Span>;

/// Lay a table out in `width`. It always fills it, so that all blocks of a
/// document end at the same edge.
pub(super) fn render(c: &mut Composer, table: &TableBlock, width: usize) -> Vec<Line> {
    let mut cols = column_widths(table, cell_width);
    if cols.is_empty() {
        return Vec::new();
    }
    if let Some(lines) = gallery(c, table, width) {
        return lines;
    }
    let words = column_widths(table, longest_word);
    let budget = width.saturating_sub(overhead(cols.len()));
    narrow(&mut cols.iter_mut().collect::<Vec<_>>(), &words, budget);

    if c.fills() {
        open_table(c, table, &cols, width)
    } else {
        boxed_table(c, table, &cols, width)
    }
}

/// Whether every column still has room for its words in `width`.
pub(super) fn wraps_well(table: &TableBlock, width: usize) -> bool {
    let cols = column_widths(table, longest_word);
    cols.iter().sum::<usize>() + overhead(cols.len()) <= width
}

fn longest_word(cell: &Cell) -> usize {
    let text: String = cell.iter().map(|span| span.text.as_str()).collect();
    let words = text.split_whitespace().map(widest_piece);
    words.max().unwrap_or(0).min(WORD)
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

/// Figures by the cell they are in.
type Drawn = BTreeMap<(usize, usize), usize>;

/// A table with pictures in it, next to each other like on a web page. `None`
/// when there are none, or none that can be drawn yet.
fn gallery(c: &mut Composer, table: &TableBlock, width: usize) -> Option<Vec<Line>> {
    let ncols = column_widths(table, |_| 0).len();
    // Three cells between two columns, and none at the edges.
    let room = width.saturating_sub((ncols - 1) * 3);
    let share = (room / ncols).max(MIN_COL);
    let mut drawn = Drawn::new();
    for (&at, picture) in &table.pictures {
        let source = FigureSource::Image {
            src: picture.src.clone(),
            size: picture.size,
        };
        if let Some(id) = c.reserve(source, share) {
            drawn.insert(at, id);
        }
    }
    if drawn.is_empty() {
        return None;
    }

    // A picture takes the place of its name, as many empty lines as it's high.
    let mut under = TableBlock {
        header: header_cells(table),
        ..table.clone()
    };
    for (&(y, x), id) in &drawn {
        let row = match y {
            0 => Some(&mut under.header),
            _ => under.rows.get_mut(y - 1),
        };
        if let Some(cell) = row.and_then(|row| row.get_mut(x)) {
            *cell = vec![Span::body("\n".repeat(c.cells_of(*id).1))];
            cell.extend(table.pictures[&(y, x)].caption.iter().cloned());
        }
    }
    let cols = gallery_columns(c, &under, &drawn, room, share);

    let p = *c.palette();
    let mut out = Vec::new();
    if !under.header.is_empty() {
        out.extend(gallery_row(c, &under, 0, &cols, &drawn));
        let rule = c.glyphs().heavy_rule().repeat(width);
        let color = mix(p.page, p.accent, 0.6);
        out.push(Line::of(vec![Run::decor(rule, fg(color))]));
    }
    for y in 1..=under.rows.len() {
        if y > 1 && drawn.range((y, 0)..(y + 1, 0)).next().is_some() {
            out.push(Line::blank());
        }
        out.extend(gallery_row(c, &under, y, &cols, &drawn));
    }
    Some(out)
}

/// Pictures get what they need, and the other columns share the rest. With
/// pictures in all of them, columns are equal and reach both edges.
fn gallery_columns(
    c: &Composer,
    under: &TableBlock,
    drawn: &Drawn,
    room: usize,
    share: usize,
) -> Vec<usize> {
    let mut cols = column_widths(under, cell_width);
    let widest_picture = |x: usize| {
        let pictures = drawn.iter().filter(|((_, column), _)| *column == x);
        pictures.map(|(_, id)| c.cells_of(*id).0).max()
    };
    let pictures: Vec<Option<usize>> = (0..cols.len()).map(widest_picture).collect();
    if pictures.iter().all(Option::is_some) {
        let left_over = room.saturating_sub(share * cols.len());
        return (0..cols.len())
            .map(|x| share + usize::from(x < left_over))
            .collect();
    }

    let mut texts = Vec::new();
    let mut words = Vec::new();
    let mut taken = 0;
    let longest = column_widths(under, longest_word);
    for ((col, picture), word) in cols.iter_mut().zip(pictures).zip(longest) {
        if let Some(picture) = picture {
            *col = picture.max((*col).min(share));
            taken += *col;
        } else {
            texts.push(col);
            words.push(word);
        }
    }
    narrow(&mut texts, &words, room.saturating_sub(taken));
    cols
}

/// Row `y` of a gallery: pictures, and the text below or beside them.
fn gallery_row(
    c: &Composer,
    under: &TableBlock,
    y: usize,
    cols: &[usize],
    drawn: &Drawn,
) -> Vec<Line> {
    let cells = match y {
        0 => &under.header,
        _ => &under.rows[y - 1],
    };
    let gap = Run::decor(" ", Style::default());
    let mut lines = row_lines(c, cells, cols, &under.aligns, &gap);
    for line in &mut lines {
        // A picture needs no space around it to stand out from the page.
        for edge in [0, line.runs.len() - 1] {
            line.runs[edge].text.pop();
        }
    }
    let mut left = 0;
    for (x, col) in cols.iter().enumerate() {
        if let Some(&id) = drawn.get(&(y, x)) {
            let (wide, high) = c.cells_of(id);
            let start = left
                + match under.aligns.get(x) {
                    Some(Align::Center) => col.saturating_sub(wide) / 2,
                    Some(Align::Right) => col.saturating_sub(wide),
                    _ => 0,
                };
            let link = under.pictures.get(&(y, x)).and_then(|it| it.link);
            for (row, line) in (0..).zip(lines.iter_mut().take(high)) {
                line.beside.push(Beside {
                    col: start,
                    id,
                    row,
                });
                if let Some(link) = link {
                    line.link_cells(&(start..start + wide), link);
                }
            }
        }
        left += col + 3;
    }
    lines
}

fn boxed_table(c: &Composer, table: &TableBlock, cols: &[usize], width: usize) -> Vec<Line> {
    // Goes to the end of each row, so that numbers stay next to their names.
    let slack = width.saturating_sub(cols.iter().sum::<usize>() + overhead(cols.len()));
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
            format!(
                "{}{}{}{}",
                joints[0],
                segments.join(joints[1]),
                h.repeat(slack),
                joints[2]
            ),
            border,
        )])
    };
    let bar = Run::decor(v, border);
    let framed = |cells: &[Cell]| {
        let mut lines = row_lines(c, cells, cols, &table.aligns, &bar);
        for line in &mut lines {
            line.prepend(bar.clone());
            line.runs
                .push(Run::decor(" ".repeat(slack), Style::default()));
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

/// Take from the widest columns until all of them fit into `budget`. None gets
/// narrower than its longest word, as given in `words`, unless they don't fit.
fn narrow(cols: &mut [&mut usize], words: &[usize], budget: usize) {
    if cols.iter().map(|col| **col).sum::<usize>() <= budget {
        return;
    }
    let mut least = words.to_vec();
    if words.iter().sum::<usize>() > budget {
        for (col, word) in cols.iter_mut().zip(words) {
            **col = *word;
        }
        least = vec![MIN_COL; cols.len()];
    }
    // The width that nothing but a long word goes beyond.
    let at = |limit: usize, col: usize, least: usize| col.min(limit).max(least);
    let total = |limit: usize| {
        let widths = cols.iter().zip(&least);
        widths.map(|(col, least)| at(limit, **col, *least)).sum()
    };
    let (mut limit, mut too_wide) = (0, budget + 1);
    while limit + 1 < too_wide {
        let middle = limit.midpoint(too_wide);
        let total: usize = total(middle);
        if total <= budget {
            limit = middle;
        } else {
            too_wide = middle;
        }
    }
    let mut rest = budget.saturating_sub(total(limit));
    for (col, least) in cols.iter_mut().zip(least) {
        let width = at(limit, **col, least);
        let one_more = usize::from(rest > 0 && width < **col && width == limit);
        **col = width + one_more;
        rest -= one_more;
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

    fn narrowed(cols: &[usize], words: &[usize], budget: usize) -> Vec<usize> {
        let mut cols = cols.to_vec();
        narrow(&mut cols.iter_mut().collect::<Vec<_>>(), words, budget);
        cols
    }

    #[test]
    fn columns_are_narrowed_from_the_widest() {
        assert_eq!(narrowed(&[5, 5], &[3, 3], 80), [5, 5]);
        assert_eq!(narrowed(&[10, 60], &[3, 3], 40), [10, 30]);
        assert_eq!(narrowed(&[30, 30, 30], &[3; 3], 20), [7, 7, 6]);
        assert_eq!(narrowed(&[30, 30, 30], &[3; 3], 2), [3; 3]);
    }

    #[test]
    fn a_column_keeps_its_longest_word_if_it_can() {
        assert_eq!(narrowed(&[28, 90, 90], &[28, 9, 9], 60), [28, 16, 16]);
        assert_eq!(narrowed(&[28, 90, 90], &[28, 9, 9], 46), [28, 9, 9]);
        assert_eq!(narrowed(&[28, 90, 90], &[28, 9, 9], 40), [22, 9, 9]);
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
            pictures: BTreeMap::new(),
        };
        let prose = "a long sentence that can wrap wherever it likes ".repeat(4);
        assert!(wraps_well(&table(&["Name", &prose]), 60));
        assert!(!fits(&table(&["Name", &prose]), 60));
        let address = format!("https://example.com/{}", "path/".repeat(20));
        assert!(wraps_well(&table(&["Name", &address]), 60));
        assert!(!wraps_well(&table(&["somewhat-long-words"; 5]), 60));
        assert!(!wraps_well(
            &table(&["SOME_RATHER_LONG_VARIABLE_NAME"; 2]),
            60
        ));
    }
}
