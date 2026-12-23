//! Navigation data read straight from the document's dictionaries: outline,
//! links, and the destinations both of them point at.

use std::collections::{HashMap, HashSet};

use hayro::hayro_interpret::TransformExt;
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, Number, ObjRef, Object, Rect as PdfRect, String as PdfString,
};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo;

use super::geometry::cast::f32_from;
use super::geometry::{Rect, page_size};
use super::guard::{MAX_DEPTH, MAX_DESTINATIONS, MAX_LINKS, MAX_OUTLINE};

/// An entry of the document's table of contents.
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineEntry {
    pub title: String,
    /// Nesting depth, starting at 0.
    pub level: u8,
    /// Index of the page it points to.
    pub page: usize,
    /// Distance from the top of that page in points, if the entry gives one.
    pub y: Option<f32>,
}

/// A clickable area on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub rect: Rect,
    pub target: LinkTarget,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinkTarget {
    /// Whatever the document says, verbatim. It is untrusted input and may use
    /// any scheme, so check it before handing it to a browser.
    Url(String),
    Page {
        page: usize,
        /// Distances from the left and the top of that page in points, if the
        /// link gives them.
        x: Option<f32>,
        y: Option<f32>,
    },
}

/// Named destinations and page object numbers, both needed to follow a link.
#[derive(Default)]
pub(super) struct Destinations {
    pages: HashMap<(u32, i32), usize>,
    named: HashMap<Vec<u8>, Spot>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Spot {
    page: usize,
    x: Option<f32>,
    y: Option<f32>,
}

impl Destinations {
    pub fn read(pdf: &Pdf) -> Self {
        let pages = pdf
            .pages()
            .iter()
            .enumerate()
            .filter_map(|(index, page)| {
                let id = page.raw().obj_id()?;
                Some(((id.obj_number, id.gen_number), index))
            })
            .collect();
        let mut out = Self {
            pages,
            named: HashMap::new(),
        };
        let Some(catalog) = catalog(pdf) else {
            return out;
        };
        // PDF 1.1 keeps names in a flat dictionary, later versions in a tree.
        if let Some(names) = catalog.get::<Dict<'_>>("Dests") {
            for key in names.keys().take(MAX_DESTINATIONS) {
                if let Some(spot) = names
                    .get::<Object<'_>>(key.as_ref())
                    .and_then(|value| out.explicit(pdf, value))
                {
                    out.named.insert(key.as_ref().to_vec(), spot);
                }
            }
        }
        if let Some(tree) = catalog
            .get::<Dict<'_>>("Names")
            .and_then(|names| names.get::<Dict<'_>>("Dests"))
        {
            out.read_name_tree(pdf, tree);
        }
        out
    }

    fn read_name_tree(&mut self, pdf: &Pdf, root: Dict<'_>) {
        let mut visited = Visited::default();
        let mut pending = vec![(root, 0)];
        while let Some((node, depth)) = pending.pop() {
            if depth > MAX_DEPTH || self.named.len() >= MAX_DESTINATIONS || !visited.enter(&node) {
                continue;
            }
            if let Some(kids) = node.get::<Array<'_>>("Kids") {
                pending.extend(kids.filter_iter::<Dict<'_>>().map(|kid| (kid, depth + 1)));
            }
            let Some(names) = node.get::<Array<'_>>("Names") else {
                continue;
            };
            let mut entries = names.raw_iter().map(|entry| resolve(pdf, entry));
            while let (Some(name), Some(value)) = (entries.next(), entries.next()) {
                if let Some(name) = name.and_then(Object::into_string)
                    && let Some(spot) = value.and_then(|value| self.explicit(pdf, value))
                {
                    self.named.insert(name.as_bytes().to_vec(), spot);
                }
            }
        }
    }

    /// Resolves any form of destination: a name, or an explicit array.
    fn resolve(&self, pdf: &Pdf, value: Object<'_>) -> Option<Spot> {
        match value {
            Object::Name(name) => self.named.get(name.as_ref()).copied(),
            Object::String(name) => self.named.get(name.as_bytes()).copied(),
            other => self.explicit(pdf, other),
        }
    }

    /// Reads `[page /XYZ left top zoom]` and its relatives.
    fn explicit(&self, pdf: &Pdf, value: Object<'_>) -> Option<Spot> {
        let array = match value {
            Object::Array(array) => array,
            Object::Dict(dict) => dict.get::<Array<'_>>("D")?,
            _ => return None,
        };
        let mut items = array.raw_iter();
        let index = match items.next()? {
            MaybeRef::Ref(ObjRef {
                obj_number,
                gen_number,
            }) => *self.pages.get(&(obj_number, gen_number))?,
            // Only valid in links to other files, but some writers use it here.
            MaybeRef::NotRef(object) => usize::try_from(object.into_i32()?).ok()?,
        };
        let page = pdf.pages().get(index)?;

        let mut items = items.map(|item| resolve(pdf, item));
        let kind = items.next().flatten().and_then(Object::into_name);
        let numbers: Vec<Option<f64>> = items
            .take(4)
            .map(|item| item?.into_number().map(|n: Number| n.as_f64()))
            .collect();
        let number = |at: usize| numbers.get(at).copied().flatten();
        let spot = |x: f64, y: f64| place(page, kurbo::Point::new(x, y));
        let height = |x: f64, y: f64| spot(x, y).1;
        // On a page turned sideways the height depends on the horizontal
        // position alone, so without one there is nothing to go by.
        let anywhere = |y: f64| {
            let sides = page.crop_box();
            let (left, right) = (height(sides.x0, y), height(sides.x1, y));
            ((left - right).abs() < 0.5).then_some(left)
        };
        let y = match kind.as_deref() {
            Some(b"XYZ") => number(1).and_then(|top| {
                number(0).map_or_else(|| anywhere(top), |left| Some(height(left, top)))
            }),
            Some(b"FitH" | b"FitBH") => number(0).and_then(anywhere),
            Some(b"FitR") => match (number(0), number(1), number(2), number(3)) {
                (Some(left), Some(bottom), Some(right), Some(top)) => {
                    Some(height(left, bottom).min(height(right, top)))
                }
                _ => None,
            },
            _ => None,
        };
        let x = match (kind.as_deref(), number(0), number(1)) {
            (Some(b"XYZ" | b"FitR"), Some(left), Some(other)) => Some(spot(left, other).0),
            _ => None,
        };
        let size = page_size(page);
        Some(Spot {
            page: index,
            x: x.map(|x| x.clamp(0.0, size.0)),
            y: y.map(|y| y.clamp(0.0, size.1)),
        })
    }

    /// Where an outline item or a link annotation leads.
    fn follow(&self, pdf: &Pdf, item: &Dict<'_>) -> Option<LinkTarget> {
        let to_page = |spot: Spot| LinkTarget::Page {
            page: spot.page,
            x: spot.x,
            y: spot.y,
        };
        if let Some(destination) = item.get::<Object<'_>>("Dest") {
            return self.resolve(pdf, destination).map(to_page);
        }
        let action = item.get::<Dict<'_>>("A")?;
        match &*action.get::<Name<'_>>("S")? {
            b"GoTo" => self
                .resolve(pdf, action.get::<Object<'_>>("D")?)
                .map(to_page),
            b"URI" => {
                let url = decode_text(action.get::<PdfString<'_>>("URI")?.as_bytes());
                (!url.is_empty()).then_some(LinkTarget::Url(url))
            }
            _ => None,
        }
    }
}

/// Reads the table of contents, depth first.
pub(super) fn outline(pdf: &Pdf, destinations: &Destinations) -> Vec<OutlineEntry> {
    let Some(first) = catalog(pdf)
        .and_then(|catalog| catalog.get::<Dict<'_>>("Outlines"))
        .and_then(|outlines| outlines.get::<Dict<'_>>("First"))
    else {
        return Vec::new();
    };

    let mut found: Vec<(String, u8, Option<Spot>)> = Vec::new();
    let mut visited = Visited::default();
    let mut pending = vec![(first, 0_u8)];
    while let Some((item, level)) = pending.pop() {
        if found.len() >= MAX_OUTLINE || !visited.enter(&item) {
            continue;
        }
        let title = item
            .get::<PdfString<'_>>("Title")
            .map(|title| decode_text(title.as_bytes()))
            .unwrap_or_default();
        let spot = match destinations.follow(pdf, &item) {
            Some(LinkTarget::Page { page, x, y }) => Some(Spot { page, x, y }),
            _ => None,
        };
        found.push((title, level, spot));
        // The next sibling waits until this item's children are done.
        if let Some(next) = item.get::<Dict<'_>>("Next") {
            pending.push((next, level));
        }
        if level < MAX_DEPTH
            && let Some(child) = item.get::<Dict<'_>>("First")
        {
            pending.push((child, level + 1));
        }
    }

    // A heading that only groups others leads to the first of them that leads
    // anywhere: the nearest one further on, unless the list has moved back up
    // to the level of the heading by then.
    let mut entries: Vec<OutlineEntry> = Vec::with_capacity(found.len());
    let mut following: Option<(u8, Spot)> = None;
    for (title, level, spot) in found.into_iter().rev() {
        let spot = spot.or_else(|| {
            following
                .filter(|(highest, _)| *highest > level)
                .map(|(_, spot)| spot)
        });
        following = match spot {
            Some(spot) => Some((level, spot)),
            None => following.map(|(highest, spot)| (highest.min(level), spot)),
        };
        if let Some(Spot { page, y, .. }) = spot
            && !title.is_empty()
        {
            entries.push(OutlineEntry {
                title,
                level,
                page,
                y,
            });
        }
    }
    entries.reverse();
    entries
}

/// Reads the links on one page.
pub(super) fn links(pdf: &Pdf, page: &Page<'_>, destinations: &Destinations) -> Vec<Link> {
    let Some(annotations) = page.raw().get::<Array<'_>>("Annots") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for annotation in annotations.filter_iter::<Dict<'_>>() {
        if out.len() >= MAX_LINKS {
            break;
        }
        if annotation.get::<Name<'_>>("Subtype").as_deref() != Some(b"Link") {
            continue;
        }
        let Some(target) = destinations.follow(pdf, &annotation) else {
            continue;
        };
        for rect in areas(page, &annotation) {
            out.push(Link {
                rect,
                target: target.clone(),
            });
        }
    }
    out
}

/// A link that wraps lists one quadrilateral per line besides its bounding box.
fn areas(page: &Page<'_>, annotation: &Dict<'_>) -> Vec<Rect> {
    let bounds = annotation.get::<PdfRect>("Rect").map(|rect| {
        let (x0, y0) = place(page, kurbo::Point::new(rect.x0, rect.y0));
        let (x1, y1) = place(page, kurbo::Point::new(rect.x1, rect.y1));
        Rect::new(x0, y0, x1, y1)
    });
    let corners: Vec<(f32, f32)> = annotation
        .get::<Array<'_>>("QuadPoints")
        .map(|points| points.iter::<f64>().take(8 * 64).collect::<Vec<_>>())
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[x, y]| place(page, kurbo::Point::new(*x, *y)))
        .collect();
    let quads: Vec<Rect> = corners
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|quad| {
            let x = quad.iter().map(|corner| corner.0);
            let y = quad.iter().map(|corner| corner.1);
            let quad = Rect {
                x0: x.clone().fold(f32::INFINITY, f32::min),
                y0: y.clone().fold(f32::INFINITY, f32::min),
                x1: x.fold(f32::NEG_INFINITY, f32::max),
                y1: y.fold(f32::NEG_INFINITY, f32::max),
            };
            // Quads outside the annotation are to be ignored, says the spec.
            bounds.as_ref().and_then(|bounds| quad.intersect(bounds))
        })
        .collect();
    if quads.is_empty() {
        bounds.into_iter().collect()
    } else {
        quads
    }
}

/// Maps a point from PDF user space to page points.
fn place(page: &Page<'_>, point: kurbo::Point) -> (f32, f32) {
    let placed = page.initial_transform(true).to_kurbo() * point;
    (f32_from(placed.x), f32_from(placed.y))
}

/// Looks up an array item. Going through the raw items keeps the rest of an
/// array readable when a reference in it leads nowhere.
fn resolve<'a>(pdf: &'a Pdf, item: MaybeRef<Object<'a>>) -> Option<Object<'a>> {
    match item {
        MaybeRef::Ref(target) => pdf.xref().get::<Object<'_>>(target.into()),
        MaybeRef::NotRef(object) => Some(object),
    }
}

fn catalog(pdf: &Pdf) -> Option<Dict<'_>> {
    pdf.xref().get::<Dict<'_>>(pdf.xref().root_id())
}

/// Remembers which dictionaries a walk has been through. Malformed files link
/// their trees into circles.
#[derive(Default)]
struct Visited {
    objects: HashSet<(u32, i32)>,
    direct: usize,
}

impl Visited {
    fn enter(&mut self, dict: &Dict<'_>) -> bool {
        if let Some(id) = dict.obj_id() {
            return self.objects.insert((id.obj_number, id.gen_number));
        }
        self.direct += 1;
        self.direct < MAX_OUTLINE
    }
}

/// Decodes a PDF text string: UTF-16 or UTF-8 when marked as such, otherwise
/// `PDFDocEncoding`.
pub(super) fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |data: &[u8], read: fn([u8; 2]) -> u16| {
        let units = data.as_chunks::<2>().0.iter().map(|pair| read(*pair));
        char::decode_utf16(units)
            .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect::<String>()
    };
    let text = match bytes {
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // Plenty of writers emit bare UTF-8. Text that is valid as such and not
        // plain ASCII is vanishingly unlikely to be anything else.
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|byte| doc_encoding(*byte)).collect(),
        },
    };
    let mut clean = String::with_capacity(text.len());
    let mut in_language_tag = false;
    for ch in text.chars() {
        match ch {
            // UTF-16 strings can carry a language code between escapes.
            '\u{1B}' => in_language_tag = !in_language_tag,
            _ if in_language_tag => {}
            _ if ch.is_control() || ch.is_whitespace() => {
                if !clean.ends_with(' ') {
                    clean.push(' ');
                }
            }
            _ => clean.push(ch),
        }
    }
    clean.trim().to_owned()
}

fn doc_encoding(byte: u8) -> char {
    const ACCENTS: [char; 8] = [
        '\u{2D8}', '\u{2C7}', '\u{2C6}', '\u{2D9}', '\u{2DD}', '\u{2DB}', '\u{2DA}', '\u{2DC}',
    ];
    const SPECIALS: [char; 33] = [
        '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{192}',
        '\u{2044}', '\u{2039}', '\u{203A}', '\u{2212}', '\u{2030}', '\u{201E}', '\u{201C}',
        '\u{201D}', '\u{2018}', '\u{2019}', '\u{201A}', '\u{2122}', '\u{FB01}', '\u{FB02}',
        '\u{141}', '\u{152}', '\u{160}', '\u{178}', '\u{17D}', '\u{131}', '\u{142}', '\u{153}',
        '\u{161}', '\u{17E}', '\u{FFFD}', '\u{20AC}',
    ];
    match byte {
        0x18..=0x1F => ACCENTS[usize::from(byte - 0x18)],
        0x80..=0xA0 => SPECIALS[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

#[cfg(test)]
mod tests {
    use super::decode_text;

    #[test]
    fn text_strings_decode_in_every_encoding() {
        assert_eq!(
            decode_text(b"\xFE\xFF\x00H\x00\xE9\xD8\x3D\xDE\x00"),
            "H\u{E9}\u{1F600}"
        );
        assert_eq!(decode_text(b"\xFF\xFEH\x00i\x00"), "Hi");
        assert_eq!(decode_text(b"\xEF\xBB\xBFna\xC3\xAFve"), "na\u{EF}ve");
        assert_eq!(decode_text(b"dash \x84 caf\xE9"), "dash \u{2014} caf\u{E9}");
        assert_eq!(
            decode_text(b"\xFE\xFF\x00\x1B\x00e\x00n\x00\x1B\x00O\x00k"),
            "Ok"
        );
        assert_eq!(decode_text(b"  two\r\n lines "), "two lines");
    }

    #[test]
    fn broken_utf16_is_replaced_not_dropped() {
        assert_eq!(decode_text(b"\xFE\xFF\xD8\x3D\x00A\x00"), "\u{FFFD}A");
    }
}
