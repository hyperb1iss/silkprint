//! Which column each cell of an HTML table is in.
//!
//! Cells can cover several rows and columns, so the third one of a row may
//! well be in the fifth column. Rows may also have fewer cells than others.

use ego_tree::NodeRef;
use scraper::node::Node;

use crate::render::csv::is_mostly_gaps;

/// Columns and rows a single cell may cover.
const MAX_SPAN: usize = 1000;
/// Columns from which on cells cover only themselves.
const MAX_COVERED: usize = 10_000;

pub(crate) struct Grid<'a> {
    pub width: usize,
    /// Whether the first row names the columns.
    pub has_header: bool,
    pub rows: Vec<Vec<Cell<'a>>>,
}

pub(crate) struct Cell<'a> {
    pub node: NodeRef<'a, Node>,
    pub column: usize,
    pub columns: usize,
    pub rows: usize,
}

impl<'a> Grid<'a> {
    /// The rows of `table` that have any cells. A table in a cell brings its
    /// rows itself.
    pub(crate) fn read(table: NodeRef<'a, Node>) -> Self {
        // Rows with the number of the first row after their section. Those
        // without cells count until everything has its place.
        let mut rows = Vec::new();
        let mut has_header = false;
        for section in std::iter::once(table).chain(table.children()) {
            let is_head = name(section) == "thead";
            if !is_head && !matches!(name(section), "table" | "tbody" | "tfoot") {
                continue;
            }
            let in_section = section.children().filter(|row| name(*row) == "tr");
            let end = rows.len() + in_section.clone().count();
            for row in in_section {
                let cells: Vec<_> = row
                    .children()
                    .filter(|cell| matches!(name(*cell), "td" | "th"))
                    .collect();
                if !cells.is_empty() && rows.iter().all(|(row, _): &(Vec<_>, _)| row.is_empty()) {
                    has_header = is_head || cells.iter().all(|cell| name(*cell) == "th");
                }
                rows.push((cells, end));
            }
        }
        let rows = place(rows);
        Self {
            width: rows.iter().flatten().map(Cell::end).max().unwrap_or(0),
            has_header,
            rows,
        }
    }

    /// Whether filling up the rows would take far more cells than there are.
    pub(crate) fn is_mostly_gaps(&self) -> bool {
        let cells = self.rows.iter().map(Vec::len).sum();
        is_mostly_gaps(self.rows.len(), self.width, cells)
    }
}

impl Cell<'_> {
    fn end(&self) -> usize {
        self.column + self.columns
    }

    pub(crate) fn is_heading(&self) -> bool {
        name(self.node) == "th"
    }
}

fn name(node: NodeRef<'_, Node>) -> &str {
    node.value().as_element().map_or("", |el| el.name())
}

fn place(rows: Vec<(Vec<NodeRef<'_, Node>>, usize)>) -> Vec<Vec<Cell<'_>>> {
    // The first row that is free again in each column.
    let mut free: Vec<usize> = Vec::new();
    let mut placed: Vec<Vec<Cell<'_>>> = Vec::with_capacity(rows.len());
    for (y, (row, section_end)) in rows.into_iter().enumerate() {
        let is_free = |free: &[usize], column: usize| free.get(column).is_none_or(|row| *row <= y);
        let mut column = 0;
        let mut line = Vec::with_capacity(row.len());
        for node in row {
            while !is_free(&free, column) {
                column += 1;
            }
            let span = |name: &str| {
                let value = node.value().as_element().and_then(|el| el.attr(name));
                let value = value.and_then(|value| value.trim().parse::<usize>().ok());
                value.unwrap_or(1).min(MAX_SPAN)
            };
            let wanted = if column < MAX_COVERED {
                span("colspan").max(1)
            } else {
                1
            };
            let columns = (0..wanted)
                .take_while(|offset| is_free(&free, column + offset))
                .count();
            // None of the sections of a table reaches into the next one.
            let rows = match span("rowspan") {
                0 => section_end - y,
                rows => rows.min(section_end - y),
            };
            if free.len() < column + columns {
                free.resize(column + columns, 0);
            }
            free[column..column + columns].fill(y + rows);
            line.push(Cell {
                node,
                column,
                columns,
                rows,
            });
            column += columns;
        }
        placed.push(line);
    }

    // The same goes for rows as for columns: only those that a cell begins in
    // can be told apart.
    let mut above = 0;
    let filled: Vec<usize> = std::iter::once(0)
        .chain(placed.iter().map(|row| {
            above += usize::from(!row.is_empty());
            above
        }))
        .collect();
    for (y, row) in placed.iter_mut().enumerate() {
        for cell in row {
            cell.rows = filled[y + cell.rows] - filled[y];
        }
    }
    placed.retain(|row| !row.is_empty());

    let mut starts: Vec<usize> = placed.iter().flatten().map(|cell| cell.column).collect();
    starts.sort_unstable();
    starts.dedup();
    let column = |at: usize| starts.partition_point(|start| *start < at);
    for cell in placed.iter_mut().flatten() {
        let end = column(cell.end());
        cell.column = column(cell.column);
        cell.columns = end - cell.column;
    }
    placed
}

#[cfg(test)]
mod tests {
    use scraper::Html;

    use super::*;

    /// Every row as `text@column`, with `+columns` and `/rows` where a cell
    /// covers more than one.
    fn placed(html: &str) -> Vec<String> {
        let page = Html::parse_fragment(html);
        let mut nodes = page.tree.root().descendants();
        let table = nodes.find(|node| name(*node) == "table").expect("a table");
        let cell = |cell: &Cell<'_>| {
            let text = cell
                .node
                .descendants()
                .filter_map(|it| it.value().as_text());
            let text = text.map(|text| &**text).collect::<String>();
            let more = |sign: &str, count: usize| match count {
                1 => String::new(),
                _ => format!("{sign}{count}"),
            };
            let (columns, rows) = (more("+", cell.columns), more("/", cell.rows));
            format!("{text}@{}{columns}{rows}", cell.column)
        };
        let rows = Grid::read(table).rows;
        let rows = rows.iter();
        rows.map(|row| row.iter().map(cell).collect::<Vec<_>>().join(" "))
            .collect()
    }

    #[test]
    fn cells_keep_out_of_the_way_of_larger_ones() {
        let html = "<table><tr><th rowspan=2>name<th colspan=2>size<tr><th>w<th>h\
            <tr><td>a<td>1<td>2<tr><td>b<tr><td>c<td>3<td>4</table>";
        assert_eq!(
            placed(html),
            [
                "name@0/2 size@1+2",
                "w@1 h@2",
                "a@0 1@1 2@2",
                "b@0",
                "c@0 3@1 4@2"
            ]
        );
        // Where two cells ask for the same place, the first one has it.
        let html = "<table><tr><td>a<td rowspan=3>b<tr><td colspan=2>c<tr><td>d<td>e</table>";
        assert_eq!(placed(html), ["a@0 b@1/3", "c@0", "d@0 e@2"]);
    }

    #[test]
    fn spans_end_with_the_table() {
        let html = "<table><tr><td colspan=100 rowspan=9>a<tr><td>b</table>";
        assert_eq!(placed(html), ["a@0/2", "b@1"]);
        let html = "<table><tr><td colspan=100%>a<td colspan=-1>b<td colspan=0>c</table>";
        assert_eq!(placed(html), ["a@0 b@1 c@2"]);
    }

    #[test]
    fn spans_end_with_their_section() {
        for rows in ["2", "0", "9"] {
            let html = format!(
                "<table><thead><tr><th rowspan={rows}>name<th>size\
                 <tbody><tr><td>a<td rowspan={rows}>10<tr><td>b<tfoot><tr><td>c<td>30</table>"
            );
            let placed = placed(&html);
            assert_eq!(placed, ["name@0 size@1", "a@0 10@1/2", "b@0", "c@0 30@1"]);
        }
    }

    #[test]
    fn rows_without_cells_end_spans_as_well() {
        let html = "<table><tr></tr><tr><th>name<th>size<tr><td rowspan=2>a<td rowspan=2>10\
            <tr></tr><tr><td rowspan=3>b<td>20<tr></tr><tr><td>30</table>";
        assert_eq!(
            placed(html),
            ["name@0 size@1", "a@0 10@1", "b@0/2 20@1", "30@1"]
        );
    }

    #[test]
    fn a_header_is_all_headings() {
        let has_header = |rows: &str| {
            let page = Html::parse_fragment(&format!("<table>{rows}</table>"));
            let mut nodes = page.tree.root().descendants();
            Grid::read(nodes.find(|node| name(*node) == "table").expect("a table")).has_header
        };
        assert!(has_header("<tr><th>a<th>b<tr><td>1<td>2"));
        assert!(has_header("<thead><tr><td>a<td>b<tbody><tr><td>1<td>2"));
        assert!(!has_header("<tr><td>a<td>b<tr><td>1<td>2"));
        assert!(!has_header("<tr><th>a<td>1<tr><th>b<td>2"));
    }

    #[test]
    fn absurd_spans_take_no_time() {
        let cells = "<td colspan=1000 rowspan=1000>x".repeat(3_000);
        let html = format!("<table>{}</table>", format!("<tr>{cells}").repeat(20));
        let rows = placed(&html);
        assert_eq!(rows.len(), 20);
    }
}
