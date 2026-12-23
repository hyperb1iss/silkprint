//! Delimited tables: CSV, TSV, and the semicolon and pipe dialects.

/// Delimiters worth trying, most distinctive first.
const DELIMITERS: [char; 4] = ['\t', ',', ';', '|'];

/// Records examined when guessing the delimiter.
const SNIFF_RECORDS: usize = 10;

/// Parse delimited text into rows of trimmed cells, detecting the delimiter.
///
/// Returns `None` when the quoting is broken or no cell holds any text, so the
/// caller can show the source instead of a wrong table. Line breaks inside a
/// quoted cell become spaces because both renderers lay a cell out inline.
pub fn parse_rows(source: &str) -> Option<Vec<Vec<String>>> {
    let source = source.trim_start_matches('\u{feff}');
    let (delimiter, source) = match declared_delimiter(source) {
        Some(declared) => declared,
        None => (sniff_delimiter(source), source),
    };
    let rows = records(source, delimiter, usize::MAX)?;
    let has_text = rows.iter().flatten().any(|cell| !cell.is_empty());
    (has_text && !is_mostly_gaps(rows.iter().map(Vec::len))).then_some(rows)
}

/// Whether filling the rows up to the widest one takes far more cells than
/// there are. One long line among thousands of short ones would need millions.
pub fn is_mostly_gaps(widths: impl ExactSizeIterator<Item = usize> + Clone) -> bool {
    let rows = widths.len();
    let width = widths.clone().max().unwrap_or(0);
    let cells: usize = widths.sum();
    width.saturating_mul(rows) > cells.max(50_000).saturating_mul(8)
}

/// Excel's `sep=;` first line, which names the delimiter outright.
fn declared_delimiter(source: &str) -> Option<(char, &str)> {
    let rest = source.strip_prefix("sep=")?;
    let delimiter = rest
        .chars()
        .next()
        .filter(|ch| !ch.is_control() || *ch == '\t')?;
    let (_, body) = rest.split_once('\n')?;
    Some((delimiter, body))
}

/// Pick the delimiter that splits the opening records into the same number of
/// cells, falling back to a comma.
fn sniff_delimiter(source: &str) -> char {
    DELIMITERS
        .into_iter()
        .find(|delimiter| {
            records(source, *delimiter, SNIFF_RECORDS).is_some_and(|rows| {
                let width = rows.first().map_or(0, Vec::len);
                width > 1 && rows.iter().all(|row| row.len() == width)
            })
        })
        .unwrap_or(',')
}

fn records(source: &str, delimiter: char, limit: usize) -> Option<Vec<Vec<String>>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut chars = source.chars().peekable();
    let mut quoted = false;
    let mut after_quote = false;

    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => {
                quoted = false;
                after_quote = true;
            }
            '\r' if quoted => {}
            '\n' if quoted => cell.push(' '),
            _ if quoted => cell.push(ch),
            '"' if !after_quote && cell.trim().is_empty() => {
                cell.clear();
                quoted = true;
            }
            _ if ch == delimiter => {
                row.push(take_cell(&mut cell));
                after_quote = false;
            }
            '\n' => {
                row.push(take_cell(&mut cell));
                after_quote = false;
                push_record(&mut rows, &mut row);
                if rows.len() == limit {
                    return Some(rows);
                }
            }
            _ if after_quote && !ch.is_whitespace() => return None,
            _ => cell.push(ch),
        }
    }

    if quoted {
        return None;
    }
    row.push(take_cell(&mut cell));
    push_record(&mut rows, &mut row);
    Some(rows)
}

fn take_cell(cell: &mut String) -> String {
    let text = cell.trim().to_string();
    cell.clear();
    text
}

/// Keep a finished record unless it came from a blank line.
fn push_record(rows: &mut Vec<Vec<String>>, row: &mut Vec<String>) {
    let row = std::mem::take(row);
    if row.len() > 1 || row.iter().any(|cell| !cell.is_empty()) {
        rows.push(row);
    }
}

/// Which columns hold numbers under their heading, and read best with the
/// digits lined up.
pub fn number_columns(rows: &[Vec<String>]) -> Vec<bool> {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut numbers = vec![0_usize; width];
    let mut others = vec![false; width];
    for row in rows.iter().skip(1) {
        for (idx, cell) in row.iter().enumerate().filter(|(_, cell)| !cell.is_empty()) {
            if is_number(cell) {
                numbers[idx] += 1;
            } else {
                others[idx] = true;
            }
        }
    }
    let all = numbers.into_iter().zip(others);
    all.map(|(numbers, others)| numbers > 0 && !others)
        .collect()
}

/// Amounts, in any notation: `-1,234.5`, `1 234,5`, `$12`, `12 %`, `6.02e23`.
/// Dates and codes such as `007` aren't.
fn is_number(cell: &str) -> bool {
    const SIGNS: &[char] = &['+', '-', '\u{2212}'];
    const UNITS: &[char] = &['$', '\u{20ac}', '\u{a3}', '\u{a5}', '%', ' ', '\u{a0}'];
    let cell = cell.trim_start_matches(SIGNS).trim_matches(UNITS);
    let cell = cell.trim_start_matches(SIGNS);
    let (amount, exponent) = cell.split_once(['e', 'E']).unwrap_or((cell, "0"));
    let exponent = exponent.trim_start_matches(SIGNS);
    let is_code =
        amount.starts_with('0') && amount[1..].starts_with(|ch: char| ch.is_ascii_digit());
    let separators = ['.', ',', '\'', '\u{2019}', '_', ' ', '\u{a0}', '\u{202f}'];
    !is_code
        && amount.contains(|ch: char| ch.is_ascii_digit())
        && amount
            .chars()
            .all(|ch| ch.is_ascii_digit() || separators.contains(&ch))
        && !exponent.is_empty()
        && exponent.chars().all(|ch| ch.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{is_number, number_columns, parse_rows};

    #[test]
    fn knows_a_number_from_a_code() {
        for cell in [
            "1", "-1,234.5", "1 234,5", "$12", "-$12", "12 %", "6.02e23", "1e-5", "0", "0.5",
        ] {
            assert!(is_number(cell), "{cell}");
        }
        for cell in [
            "",
            "-",
            "007",
            "2026-12-23",
            "1.2.3a",
            "e5",
            "12e",
            "v2",
            "10:30",
            "%",
        ] {
            assert!(!is_number(cell), "{cell}");
        }
    }

    #[test]
    fn finds_the_columns_of_numbers() {
        let rows = parse_rows("2024,name,n,mixed,none\na,b,1,1,\nc,d,,x,\n").expect("rows");
        assert_eq!(number_columns(&rows), [false, false, true, false, false]);
    }

    #[test]
    fn parses_basic_rows() {
        let rows = parse_rows("name,count\nalpha,1\nbeta,2\n").expect("rows");

        assert_eq!(rows[0], ["name", "count"]);
        assert_eq!(rows[2], ["beta", "2"]);
    }

    #[test]
    fn parses_quoted_cells() {
        let rows = parse_rows("name,note\nalpha,\"hello, \"\"world\"\"\"\n").expect("rows");

        assert_eq!(rows[1], ["alpha", "hello, \"world\""]);
    }

    #[test]
    fn one_long_row_does_not_widen_thousands_of_short_ones() {
        let ragged = "a,".repeat(5000) + &"\na".repeat(5000);
        assert_eq!(parse_rows(&ragged), None);
        let uneven = "a,b,c\n".to_string() + &"a\n".repeat(5000);
        assert_eq!(parse_rows(&uneven).expect("rows").len(), 5001);
    }

    #[test]
    fn quoted_cells_may_span_lines() {
        let rows = parse_rows("name,note\r\nalpha,\"one\r\ntwo\"\r\nbeta,x\r\n").expect("rows");

        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1], ["alpha", "one two"]);
        assert_eq!(rows[2], ["beta", "x"]);
    }

    #[test]
    fn detects_the_delimiter() {
        let tabs = parse_rows("name\tplace\nann\tParis, France\n").expect("tabs");
        assert_eq!(tabs[1], ["ann", "Paris, France"]);

        let semicolons = parse_rows("name;price\nann;1,50\n").expect("semicolons");
        assert_eq!(semicolons[1], ["ann", "1,50"]);

        let declared = parse_rows("sep=|\na|b\n").expect("declared");
        assert_eq!(declared, [["a", "b"]]);
    }

    #[test]
    fn ragged_rows_and_blank_lines_survive() {
        let rows = parse_rows("a,b,c\n\n1,2\n,,\n").expect("rows");

        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1], ["1", "2"]);
        assert_eq!(rows[2], ["", "", ""]);
    }

    #[test]
    fn rejects_unbalanced_quotes() {
        assert!(parse_rows("a,b\n\"oops,b\n").is_none());
        assert!(parse_rows("a,b\n\"oops\" x,b\n").is_none());
        assert!(parse_rows("\n \n").is_none());
    }
}
