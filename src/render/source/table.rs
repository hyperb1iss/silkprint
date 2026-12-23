//! Lays out table cells that span rows and columns.

use super::markup::{Align, Block, Inlines};

/// Cells a table may hold once spans are filled in.
const MAX_CELLS: usize = 200_000;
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
/// and the rest stay empty. `None` when there is nothing to show.
pub fn build_table(rows: Vec<Vec<Cell>>, header_rows: usize) -> Option<Block> {
    let mut grid: Vec<Vec<Inlines>> = Vec::with_capacity(rows.len());
    let mut aligns: Vec<Align> = Vec::new();
    // Rows each column is still covered by a cell from above.
    let mut covered: Vec<usize> = Vec::new();
    let mut total = 0;
    for row in rows {
        let mut line: Vec<Inlines> = Vec::new();
        let skip_covered = |line: &mut Vec<Inlines>, covered: &mut Vec<usize>| {
            while let Some(left) = covered.get_mut(line.len()).filter(|left| **left > 0) {
                *left -= 1;
                line.push(Inlines::default());
            }
        };
        for cell in row {
            skip_covered(&mut line, &mut covered);
            let mut content = Some(cell.content);
            for _ in 0..cell.columns.clamp(1, MAX_SPAN) {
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
        total += line.len();
        if total > MAX_CELLS {
            break;
        }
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
    let columns = body
        .iter()
        .chain([&header])
        .filter_map(|row| {
            let last = row.iter().rposition(|cell| !cell.is_blank());
            last.map(|last| last + 1)
        })
        .max()?;
    for row in body.iter_mut().chain([&mut header]) {
        row.truncate(columns);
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
    fn empty_tables_vanish() {
        assert!(build_table(vec![vec![cell(" ", 3, 1)]; 2], 1).is_none());
        assert!(build_table(Vec::new(), 0).is_none());
    }
}
