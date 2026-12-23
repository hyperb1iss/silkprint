//! Tiny PDFs, assembled by hand so that tests can also build broken ones.

use std::fmt::Write as _;

/// Collects numbered objects and writes them out with a valid xref table.
pub(crate) struct Builder {
    objects: Vec<Vec<u8>>,
}

impl Builder {
    /// Reserves object 1 for the catalog, 2 for the page tree, and 3 for a
    /// Helvetica font with standard widths.
    pub fn new() -> Self {
        let mut widths = String::new();
        for byte in 32..=126_u8 {
            let _ = write!(widths, "{} ", helvetica_width(char::from(byte)));
        }
        let font = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding \
             /FirstChar 32 /LastChar 126 /Widths [{widths}] >>"
        );
        Self {
            objects: vec![Vec::new(), Vec::new(), font.into_bytes()],
        }
    }

    /// Adds an object and returns its number.
    pub fn add(&mut self, body: impl Into<Vec<u8>>) -> usize {
        self.objects.push(body.into());
        self.objects.len()
    }

    pub fn add_stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.add(body)
    }

    /// Adds a page showing `content`, with extra entries such as `/Rotate 90`.
    pub fn page(&mut self, content: &str, media_box: &str, extra: &str) -> usize {
        let stream = self.add_stream("", content.as_bytes());
        let resources = if extra.contains("/Resources") {
            ""
        } else {
            "/Resources << /Font << /F1 3 0 R >> >>"
        };
        self.add(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Contents {stream} 0 R \
             {resources} {extra} >>"
        ))
    }

    /// Writes the file with the given pages; `catalog` adds catalog entries.
    pub fn finish(mut self, pages: &[usize], catalog: &str) -> Vec<u8> {
        let kids: Vec<String> = pages.iter().map(|page| format!("{page} 0 R")).collect();
        let kids = kids.join(" ");
        self.objects[0] = format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes();
        self.objects[1] =
            format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()).into_bytes();

        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            out.extend_from_slice(object);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        let mut tail = format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
        for offset in &offsets {
            let _ = writeln!(tail, "{offset:010} 00000 n ");
        }
        let _ = write!(
            tail,
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        );
        out.extend_from_slice(tail.as_bytes());
        out
    }
}

/// Content that prints `text` at a position, in PDF's bottom-up coordinates.
pub(crate) fn show(x: f32, y: f32, size: f32, text: &str) -> String {
    let text = text
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    format!("BT /F1 {size} Tf {x} {y} Td ({text}) Tj ET\n")
}

/// Content that prints lines downwards from `top`, 12 points apart, at 10 pt.
pub(crate) fn show_lines(x: f32, top: f32, lines: &[&str]) -> String {
    let mut y = top;
    let mut out = String::new();
    for line in lines {
        out.push_str(&show(x, y, 10.0, line));
        y -= 12.0;
    }
    out
}

/// A letter-size document with one page per content string.
pub(crate) fn pages(contents: &[String]) -> Vec<u8> {
    let mut builder = Builder::new();
    let pages: Vec<usize> = contents
        .iter()
        .map(|content| builder.page(content, "0 0 612 792", ""))
        .collect();
    builder.finish(&pages, "")
}

/// A single page with one line of text near the top.
pub(crate) fn text_page(text: &str) -> Vec<u8> {
    pages(&[show(72.0, 700.0, 12.0, text)])
}

fn helvetica_width(ch: char) -> u16 {
    match ch {
        'i' | 'j' | 'l' | '\'' => 222,
        ' ' | '!' | ',' | '.' | '/' | ':' | ';' | 'I' | 'f' | 't' | '[' | ']' | '\\' => 278,
        '(' | ')' | '-' | 'r' | '`' | '"' | '{' | '}' | '|' => 333,
        'c' | 'k' | 's' | 'v' | 'x' | 'y' | 'z' | 'J' => 500,
        'w' | 'C' | 'D' | 'H' | 'N' | 'R' | 'U' => 722,
        'm' | 'M' => 833,
        'A' | 'B' | 'E' | 'K' | 'P' | 'S' | 'V' | 'X' | 'Y' | '&' => 667,
        'F' | 'T' | 'Z' => 611,
        'G' | 'O' | 'Q' => 778,
        'W' => 944,
        '@' => 1015,
        '%' => 889,
        _ => 556,
    }
}

/// One page with lines set 12 points apart from the top down, where each item
/// is a single glyph, 6 points wide, that stands for any text at all.
pub(crate) fn glyph_page(lines: &[Vec<&str>]) -> Vec<u8> {
    let mut known: Vec<&str> = Vec::new();
    let mut content = String::new();
    for (row, line) in lines.iter().enumerate() {
        let mut codes = String::new();
        for glyph in line {
            let code = known
                .iter()
                .position(|other| other == glyph)
                .unwrap_or_else(|| {
                    known.push(glyph);
                    known.len() - 1
                });
            write!(codes, "{:02X}", code + 33).expect("writing to a string");
        }
        let y = 700 - row * 12;
        writeln!(content, "BT /U 10 Tf 72 {y} Td <{codes}> Tj ET").expect("writing to a string");
    }
    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /X def \
         /CMapType 2 def 1 begincodespacerange <00> <FF> endcodespacerange\n",
    );
    for (code, text) in known.iter().enumerate() {
        let units: String = text.encode_utf16().fold(String::new(), |mut out, unit| {
            write!(out, "{unit:04X}").expect("writing to a string");
            out
        });
        writeln!(map, "1 beginbfchar <{:02X}> <{units}> endbfchar", code + 33)
            .expect("writing to a string");
    }
    map.push_str("endcmap end end");

    let mut builder = Builder::new();
    let map = builder.add_stream("", map.as_bytes());
    let font = builder.add(format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 0 /LastChar 255 \
         /Widths [{}] /ToUnicode {map} 0 R >>",
        "600 ".repeat(256)
    ));
    let page = builder.page(
        &content,
        "0 0 612 792",
        &format!("/Resources << /Font << /U {font} 0 R >> >>"),
    );
    builder.finish(&[page], "")
}

/// A page that says "secret", for whoever has the password.
pub(crate) fn locked(password: &str) -> Vec<u8> {
    use lopdf::encryption::{EncryptionState, EncryptionVersion, Permissions};
    let mut doc = lopdf::Document::load_mem(&text_page("secret")).expect("fixture should load");
    let id = lopdf::Object::string_literal("0123456789abcdef");
    doc.trailer.set("ID", vec![id.clone(), id]);
    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password: password,
        key_length: 128,
        permissions: Permissions::all(),
    })
    .expect("encryption should be configured");
    doc.encrypt(&state).expect("fixture should encrypt");
    let mut out = Vec::new();
    doc.save_to(&mut out).expect("fixture should save");
    out
}
