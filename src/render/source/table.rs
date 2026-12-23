//! Lays out table cells that span rows and columns.

use super::html::flatten;
use super::markup::{Align, Block, Inlines};
use crate::render::csv::is_mostly_gaps;

/// Empty cells that spans may add to a table. After that they count for one.
const MAX_FILLED: usize = 200_000;
/// Columns a single cell may span.
const MAX_SPAN: usize = 200;

#[derive(Debug, Clone, Default)]
pub struct Cell {
    pub content: Inlines,
    pub align: Align,
    pub columns: usize,
    pub rows: usize,
}

/// Build a table from rows of cells, the first `header_rows` of them headings.
///
/// Markdown has no spans, so a spanning cell's text goes in its first position
/// and the rest stay empty. `None` when there is nothing to show. Rows are
/// filled up to the widest one, so a table that would be nearly all gaps is
/// written line by line instead.
pub fn build_table(rows: Vec<Vec<Cell>>, header_rows: usize) -> Option<Block> {
    let mut grid: Vec<Vec<Inlines>> = Vec::with_capacity(rows.len());
    let mut aligns: Vec<Align> = Vec::new();
    // Rows each column is still covered by a cell from above.
    let mut covered: Vec<usize> = Vec::new();
    let mut filled = 0;
    for row in rows {
        let mut line: Vec<Inlines> = Vec::new();
        let skip_covered = |line: &mut Vec<Inlines>, covered: &mut Vec<usize>| {
            while let Some(left) = covered.get_mut(line.len()).filter(|left| **left > 0) {
                *left -= 1;
                line.push(Inlines::default());
            }
        };
        if filled > MAX_FILLED {
            covered.clear();
        }
        let cells = row.len();
        for cell in row {
            skip_covered(&mut line, &mut covered);
            let mut content = Some(cell.content);
            let is_full = filled + line.len() > MAX_FILLED + cells;
            let widest = if is_full { 1 } else { MAX_SPAN };
            for _ in 0..cell.columns.clamp(1, widest) {
                let column = line.len();
                if covered.len() <= column {
                    covered.resize(column + 1, 0);
                    aligns.resize(column + 1, Align::None);
                }
                covered[column] = cell.rows.max(1) - 1;
                if aligns[column] == Align::None && cell.columns <= 1 {
                    aligns[column] = cell.align;
                }
                line.push(content.take().unwrap_or_default());
            }
        }
        skip_covered(&mut line, &mut covered);
        filled += line.len() - cells;
        grid.push(line);
    }

    let mut body = grid.split_off(header_rows.min(grid.len()));
    body.retain(|row| row.iter().any(|cell| !cell.is_blank()));
    grid.retain(|row| row.iter().any(|cell| !cell.is_blank()));
    // Markdown has room for one heading row; the others lead the body.
    let mut header = Vec::new();
    if !grid.is_empty() {
        header = grid.remove(0);
        body.splice(..0, grid);
    }
    for row in body.iter_mut().chain([&mut header]) {
        let last = row.iter().rposition(|cell| !cell.is_blank());
        row.truncate(last.map_or(0, |last| last + 1));
    }
    let widths: Vec<usize> = body.iter().chain([&header]).map(Vec::len).collect();
    let columns = widths.iter().copied().max().filter(|width| *width > 0)?;
    if is_mostly_gaps(widths.into_iter()) {
        let table = Block::Table {
            aligns,
            header,
            rows: body,
        };
        return Some(Block::Paragraph(flatten(&[table])));
    }
    aligns.truncate(columns);
    Some(Block::Table {
        aligns,
        header,
        rows: body,
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::super::markup::to_markdown;
    use super::*;

    fn cell(text: &str, columns: usize, rows: usize) -> Cell {
        Cell {
            content: Inlines::text(text),
            columns,
            rows,
            ..Cell::default()
        }
    }

    #[test]
    fn spans_leave_empty_cells_behind() {
        let table = build_table(
            vec![
                vec![cell("a", 2, 1), cell("b", 1, 2)],
                vec![cell("c", 1, 1), cell("d", 1, 1)],
                vec![cell("e", 0, 0)],
            ],
            1,
        )
        .expect("table");

        assert_eq!(
            to_markdown(&[table]),
            "| a |  | b |\n| --- | --- | --- |\n| c | d |  |\n| e |  |  |\n"
        );
    }

    #[test]
    fn absurd_spans_are_bounded() {
        let table = build_table(vec![vec![cell("a", usize::MAX, usize::MAX)]; 3], 0);

        assert!(matches!(table, Some(Block::Table { aligns, .. }) if aligns.len() <= 3 * MAX_SPAN));
    }

    #[test]
    fn long_tables_keep_every_row() {
        let rows = 70_000;
        let table = build_table(vec![vec![cell("a", 1, 1); 3]; rows], 0);

        assert!(matches!(table, Some(Block::Table { rows: kept, .. }) if kept.len() == rows));
    }

    #[test]
    fn rows_that_the_spans_overrun_keep_their_text() {
        let rows = vec![vec![cell("a", MAX_SPAN, 1); 10]; 1_000];
        let words = |table: &Block| {
            to_markdown(std::slice::from_ref(table))
                .matches('a')
                .count()
        };

        assert_eq!(build_table(rows, 0).as_ref().map(words), Some(10_000));
    }

    #[test]
    fn a_table_that_is_nearly_all_gaps_is_written_as_text() {
        let mut rows = vec![vec![cell("x", 1, 1)]; 2_000];
        rows.push(vec![cell("y", 1, 1); 2_000]);
        let table = build_table(rows, 0).expect("table");

        assert!(matches!(table, Block::Paragraph(_)));
        let markdown = to_markdown(&[table]);
        assert_eq!(markdown.matches('x').count(), 2_000);
        assert_eq!(markdown.matches('y').count(), 2_000);
    }

    #[test]
    fn empty_tables_vanish() {
        assert!(build_table(vec![vec![cell(" ", 3, 1)]; 2], 1).is_none());
        assert!(build_table(Vec::new(), 0).is_none());
    }
}
