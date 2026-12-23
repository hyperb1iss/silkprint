use std::fmt::Write;

use ego_tree::NodeRef;
use scraper::node::Node;

use crate::warnings::WarningCollector;

use super::cells::{Cell, Grid};
use super::{Around, Context, emit_children, parse_alignment};

pub(super) fn emit(
    node: NodeRef<'_, Node>,
    out: &mut String,
    around: &Around<'_>,
    warnings: &mut WarningCollector,
) {
    let grid = Grid::read(node);
    if grid.width == 0 {
        return;
    }
    if grid.is_mostly_gaps() {
        for row in &grid.rows {
            out.push('\n');
            for cell in row {
                out.push_str(&content(cell, around, warnings));
                out.push(' ');
            }
            out.push('\n');
        }
        return;
    }

    let (open, close) = if grid.has_header {
        ("\n#silkprint-headed(table(", "))\n")
    } else {
        ("\n#table(", ")\n")
    };
    let _ = writeln!(out, "{open}\n  columns: {},", grid.width);
    for (y, row) in grid.rows.iter().enumerate() {
        // Headers come back on every page the table is on, unless their cells
        // reach further down.
        let repeats = y == 0 && grid.has_header && row.iter().all(|cell| cell.rows == 1);
        out.push_str(if repeats { "  table.header(\n" } else { "" });
        for cell in row {
            let _ = write!(out, "  table.cell(x: {}, y: {y}", cell.column);
            if cell.columns > 1 {
                let _ = write!(out, ", colspan: {}", cell.columns);
            }
            if cell.rows > 1 {
                let _ = write!(out, ", rowspan: {}", cell.rows);
            }
            let _ = writeln!(out, ")[{}],", content(cell, around, warnings));
        }
        out.push_str(if repeats { "  ),\n" } else { "" });
    }
    out.push_str(close);
}

fn content(cell: &Cell<'_>, around: &Around<'_>, warnings: &mut WarningCollector) -> String {
    let mut content = String::new();
    emit_children(
        cell.node,
        &mut content,
        around,
        warnings,
        Context::TableCell,
    );
    let mut content = content.trim().to_string();
    if cell.is_heading() {
        content = format!("#strong[{content}];");
    }
    let align = cell.node.value().as_element().and_then(parse_alignment);
    match align {
        Some(align) => format!("#align({align})[{content}]"),
        None => content,
    }
}
