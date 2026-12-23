//! Behavior of [`PagedDocument`] end to end, on small hand-made files.

use std::thread;
use std::time::{Duration, Instant};

use image::{Rgb, Rgba};

use super::fixtures::{Builder, locked, pages, show, show_lines, text_page};
use super::*;

const LETTER: &str = "0 0 612 792";

fn open(bytes: Vec<u8>) -> PagedDocument {
    PagedDocument::open(bytes, None).expect("fixture should open")
}

fn near(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 1.0
}

const LEFT: [&str; 8] = [
    "The left column begins the story and",
    "carries it down the page in lines of a",
    "roughly even length, as prose set in a",
    "narrow measure does. Hyphenation is com-",
    "mon in such columns, and the reader has",
    "to put the halves together again. When",
    "the column ends the sentence continues",
    "at the top of the next one, where it is",
];
const RIGHT: [&str; 8] = [
    "finished without a break. After that the",
    "right column goes on by itself, and none",
    "of its words may be mixed into the left",
    "column even though every line shares its",
    "baseline with a line on the other side,",
    "which a naive reader would mix up. Still",
    "there is nothing more to say, so we just",
    "fill the space until the column is done.",
];

fn two_columns() -> String {
    // Drawn line by line across the gutter, the worst case for reading order.
    let mut content = show(72.0, 730.0, 18.0, "A Title Across Both Columns");
    for (row, (left, right)) in (0_u8..).zip(LEFT.iter().zip(RIGHT)) {
        let y = 690.0 - 12.0 * f32::from(row);
        content.push_str(&show(72.0, y, 10.0, left));
        content.push_str(&show(320.0, y, 10.0, right));
    }
    content
}

/// What a mouse dragged from one point to another selects on the first page.
fn drag(doc: &PagedDocument, from: Point, to: Point) -> Selection {
    let text = doc.text(0);
    let (Some(from), Some(to)) = (text.caret(from), text.caret(to)) else {
        return Selection::default();
    };
    text.select(from.min(to)..from.max(to))
}

mod opening {
    use super::*;

    #[test]
    fn garbage_and_empty_input_are_damaged() {
        for bytes in [
            Vec::new(),
            b"%PDF-1.7\n".to_vec(),
            b"not a pdf at all".to_vec(),
            vec![0xFF; 4_096],
        ] {
            let error = PagedDocument::open(bytes, None).err();
            assert!(
                matches!(error, Some(SilkprintError::PdfDamaged { .. })),
                "{error:?}"
            );
        }
    }

    #[test]
    fn truncation_at_any_point_is_an_error_or_a_readable_document() {
        let full = pages(&[two_columns(), two_columns()]);
        for end in (0..full.len()).step_by(97) {
            if let Ok(doc) = PagedDocument::open(full[..end].to_vec(), None) {
                for page in 0..doc.page_count() {
                    let _ = doc.text(page);
                    let _ = doc.render(page, 60, &PageStyle::default());
                }
            }
        }
    }

    #[test]
    fn passwords_are_asked_for_and_checked() {
        let locked = locked("open sesame");
        let error = PagedDocument::open(locked.clone(), None).err();
        assert!(
            matches!(error, Some(SilkprintError::PdfPasswordRequired)),
            "{error:?}"
        );
        let error = PagedDocument::open(locked.clone(), Some("guess")).err();
        assert!(
            matches!(error, Some(SilkprintError::PdfPasswordIncorrect)),
            "{error:?}"
        );
        let doc = PagedDocument::open(locked, Some("open sesame")).expect("password should fit");
        assert_eq!(doc.text(0).as_str(), "secret");
    }

    #[test]
    fn metadata_is_decoded() {
        let mut builder = Builder::new();
        let page = builder.page("", LETTER, "");
        let bytes = builder.finish(&[page], "");
        let mut doc = lopdf::Document::load_mem(&bytes).expect("fixture should load");
        let mut info = lopdf::Dictionary::new();
        info.set(
            "Title",
            lopdf::Object::string_literal(b"\xFE\xFF\x00\xDC\x00b\x00e\x00r".to_vec()),
        );
        info.set("Author", lopdf::Object::string_literal("  "));
        let info = doc.add_object(info);
        doc.trailer.set("Info", info);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).expect("fixture should save");
        let doc = open(bytes);
        assert_eq!(doc.title(), Some("\u{DC}ber"));
        assert_eq!(doc.author(), None);
    }

    #[test]
    fn documents_are_shared_between_threads() {
        fn check<T: Clone + Send + Sync + 'static>(_: &T) {}
        check(&open(text_page("hi")));
    }

    #[test]
    fn pages_that_do_not_exist_are_harmless() {
        let doc = open(text_page("hi"));
        assert_eq!(doc.page_size(7), (0.0, 0.0));
        assert!(doc.text(7).is_empty());
        assert!(doc.links(7).is_empty());
        assert_eq!(doc.text(usize::MAX).search("hi").len(), 0);
        assert!(doc.render(7, 100, &PageStyle::default()).is_err());
    }
}

mod reading {
    use super::*;

    #[test]
    fn words_carry_their_position_from_the_top_left() {
        let doc = open(text_page("Hello wide world"));
        let text = doc.text(0);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let words: Vec<_> = lines[0].words().collect();
        assert_eq!(
            words.iter().map(Word::text).collect::<Vec<_>>(),
            ["Hello", "wide", "world"]
        );
        let first = words[0].rect();
        assert!(near(first.x0, 72.0), "{first:?}");
        // Baseline at 700 of 792 points from the bottom, 12 point type.
        assert!(
            first.y0 < 92.0 && first.y1 > 92.0 && first.y0 > 78.0,
            "{first:?}"
        );
        assert!(words[1].rect().x0 > first.x1);
        assert!(near(lines[0].font_size(), 12.0));
    }

    #[test]
    fn words_split_on_gaps_when_there_are_no_spaces() {
        // The second string is placed by coordinates alone.
        let content = show(72.0, 700.0, 10.0, "no") + &show(86.0, 700.0, 10.0, "spaces");
        assert_eq!(open(pages(&[content])).text(0).as_str(), "no spaces");
        // Kerning inside a word is not a gap.
        let kerned = "BT /F1 10 Tf 72 700 Td [(W) 60 (A) 70 (VE) -40 (S)] TJ ET".to_owned();
        assert_eq!(open(pages(&[kerned])).text(0).as_str(), "WAVES");
    }

    #[test]
    fn letterspaced_text_stays_in_words() {
        let content = "BT /F1 10 Tf 3 Tc 72 700 Td (WIDE) Tj 45 0 Td (TITLE) Tj ET".to_owned();
        assert_eq!(open(pages(&[content])).text(0).as_str(), "WIDE TITLE");
    }

    #[test]
    fn text_printed_twice_is_read_once() {
        let bold = show(72.0, 700.0, 10.0, "Bold words") + &show(72.3, 700.0, 10.0, "Bold words");
        assert_eq!(open(pages(&[bold])).text(0).as_str(), "Bold words");
    }

    #[test]
    fn columns_are_read_one_after_the_other() {
        let doc = open(pages(&[two_columns()]));
        let text = doc.text(0);
        let mut expected = vec!["A Title Across Both Columns"];
        expected.extend(LEFT);
        expected.extend(RIGHT);
        assert_eq!(text.as_str().lines().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn tables_are_read_row_by_row() {
        let mut content = String::new();
        let rows = [
            ("Apples", "12"),
            ("Pears", "7"),
            ("Plums", "140"),
            ("Figs", "3"),
            ("Dates", "88"),
        ];
        for (row, (name, amount)) in (0_u8..).zip(rows) {
            let y = 700.0 - 14.0 * f32::from(row);
            content.push_str(&show(72.0, y, 10.0, name));
            content.push_str(&show(250.0, y, 10.0, amount));
        }
        assert_eq!(
            open(pages(&[content])).text(0).as_str(),
            "Apples 12\nPears 7\nPlums 140\nFigs 3\nDates 88"
        );
    }

    #[test]
    fn superscripts_join_their_line() {
        let content = show(72.0, 700.0, 10.0, "x")
            + &show(77.0, 704.0, 7.0, "2")
            + &show(83.0, 700.0, 10.0, "is a square")
            + &show(72.0, 688.0, 10.0, "next line");
        assert_eq!(
            open(pages(&[content])).text(0).as_str(),
            "x2 is a square\nnext line"
        );
    }

    #[test]
    fn rotated_pages_read_like_upright_ones() {
        for (rotate, size) in [
            (0, (612.0, 792.0)),
            (90, (792.0, 612.0)),
            (180, (612.0, 792.0)),
            (270, (792.0, 612.0)),
        ] {
            let mut builder = Builder::new();
            // The content is turned the other way, so it ends up level.
            let turned = match rotate {
                90 => "0 1 -1 0 612 0 cm ",
                180 => "-1 0 0 -1 612 792 cm ",
                270 => "0 -1 1 0 0 792 cm ",
                _ => "",
            };
            let height = size.1;
            let content = format!("{turned}{}", show(50.0, height - 100.0, 12.0, "level text"));
            let page = builder.page(&content, LETTER, &format!("/Rotate {rotate}"));
            let doc = open(builder.finish(&[page], ""));
            assert_eq!(doc.page_size(0), size, "rotated by {rotate}");
            let text = doc.text(0);
            assert_eq!(text.as_str(), "level text", "rotated by {rotate}");
            let rect = text
                .lines()
                .next()
                .map(|line| line.rect())
                .unwrap_or_default();
            assert!(near(rect.x0, 50.0), "rotated by {rotate}: {rect:?}");
            assert!(
                rect.y0 < 100.0 && rect.y1 > 100.0,
                "rotated by {rotate}: {rect:?}"
            );
        }
    }

    #[test]
    fn sideways_text_is_read_along_its_own_direction() {
        let content = show(72.0, 700.0, 10.0, "upright body text comes first")
            + "BT /F1 10 Tf 0 1 -1 0 40 200 Tm (margin note) Tj ET\n";
        let doc = open(pages(&[content]));
        assert_eq!(
            doc.text(0).as_str(),
            "upright body text comes first\nmargin note"
        );
        let text = doc.text(0);
        let note = text
            .lines()
            .nth(1)
            .map(|line| line.rect())
            .unwrap_or_default();
        assert!(note.height() > note.width() * 3.0, "{note:?}");
        assert!(near(note.y1, 592.0), "{note:?}");
    }

    #[test]
    fn the_crop_box_is_the_page() {
        let mut builder = Builder::new();
        let content = show(110.0, 650.0, 10.0, "inside") + &show(10.0, 10.0, 10.0, "outside");
        let page = builder.page(&content, LETTER, "/CropBox [100 100 500 700]");
        let doc = open(builder.finish(&[page], ""));
        assert_eq!(doc.page_size(0), (400.0, 600.0));
        assert_eq!(doc.text(0).as_str(), "inside");
        let rect = doc.text(0).search("inside")[0].rects[0];
        assert!(
            near(rect.x0, 10.0) && rect.y1 > 50.0 && rect.y0 < 50.0,
            "{rect:?}"
        );
    }

    #[test]
    fn invisible_text_over_a_scan_is_readable() {
        let content = "BT 3 Tr /F1 10 Tf 72 700 Td (recognized words) Tj ET".to_owned();
        assert_eq!(open(pages(&[content])).text(0).as_str(), "recognized words");
    }
}

mod searching {
    use super::*;

    fn count(doc: &PagedDocument, query: &str) -> usize {
        doc.text(0).search(query).len()
    }

    #[test]
    fn case_matters_only_when_typed() {
        let doc = open(text_page("Rust rust RUST trust"));
        assert_eq!(count(&doc, "rust"), 4);
        assert_eq!(count(&doc, "Rust"), 1);
        assert_eq!(count(&doc, "RUST"), 1);
        assert_eq!(count(&doc, "  "), 0);
        assert_eq!(count(&doc, ""), 0);
        assert_eq!(count(&doc, "corrosion"), 0);
    }

    #[test]
    fn matches_cross_lines_and_hyphens() {
        let doc = open(pages(&[two_columns()]));
        // Broken by a hyphen at the end of a line.
        let hits = doc.text(0).search("common in");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rects.len(), 2, "one box per line: {hits:?}");
        assert!(hits[0].rects[0].y1 < hits[0].rects[1].y1);
        // The hyphen can be typed too.
        assert_eq!(count(&doc, "com-mon"), 1);
        // Broken by a plain line end.
        assert_eq!(count(&doc, "story and carries"), 1);
        // From the bottom of one column to the top of the next.
        let hits = doc.text(0).search("where it is finished");
        assert_eq!(hits.len(), 1);
        assert!(hits[0].rects[1].x0 > hits[0].rects[0].x1);
        assert!(hits[0].rects[1].y0 < hits[0].rects[0].y0);
    }

    #[test]
    fn matches_do_not_overlap() {
        assert_eq!(count(&open(text_page("aaaa")), "aa"), 2);
    }

    #[test]
    fn a_match_covers_just_its_letters() {
        let doc = open(text_page("say hello there"));
        let text = doc.text(0);
        let word = text
            .lines()
            .flat_map(|line| line.words())
            .find(|word| word.text() == "hello")
            .map(|word| word.rect())
            .unwrap_or_default();
        assert_eq!(doc.text(0).search("hello")[0].rects, [word]);
        let part = doc.text(0).search("ell")[0].rects[0];
        assert!(part.x0 > word.x0 && part.x1 < word.x1);
    }
}

mod selecting {
    use super::*;

    #[test]
    fn a_drag_follows_one_column() {
        let doc = open(pages(&[two_columns()]));
        let from = doc.text(0).search("mon in")[0].rects[0];
        let to = doc.text(0).search("again")[0].rects[0];
        let middle = |rect: Rect| f32::midpoint(rect.y0, rect.y1);
        let start = Point::new(from.x0, middle(from));
        let end = Point::new(to.x1 + 0.5, middle(to));
        let expected = "mon in such columns, and the reader has to put the halves together again";
        assert_eq!(drag(&doc, start, end).text, expected);
        // Dragging upwards selects the same text.
        assert_eq!(drag(&doc, end, start).text, expected);
        assert_eq!(drag(&doc, start, end).rects.len(), 2);
    }

    #[test]
    fn selected_text_is_joined_into_prose() {
        let doc = open(pages(&[two_columns()]));
        let all = drag(&doc, Point::new(0.0, 80.0), Point::new(612.0, 792.0)).text;
        assert!(
            all.contains("Hyphenation is common in such columns"),
            "{all}"
        );
        assert!(
            all.contains("where it is finished without a break"),
            "{all}"
        );
    }

    #[test]
    fn words_and_paragraphs_are_found_under_the_pointer() {
        let doc = open(pages(&[two_columns()]));
        let text = doc.text(0);
        let word = text.search("finished")[0].rects[0];
        let point = Point::new(word.x0 + 2.0, word.y0 + 2.0);
        let picked = |range: Option<std::ops::Range<usize>>| {
            range
                .map(|range| text.select(range).text)
                .unwrap_or_default()
        };
        assert_eq!(picked(text.word_at(point)), "finished");
        let paragraph = picked(text.paragraph_at(point));
        assert!(
            paragraph.contains("where it is finished without a break"),
            "{paragraph}"
        );
        assert_eq!(text.word_at(Point::new(5.0, 5.0)), None);
        assert_eq!(text.paragraph_at(Point::new(5.0, 5.0)), None);
        assert_eq!(
            text.select(0..usize::MAX).text,
            text.select(0..text.len()).text
        );
    }

    #[test]
    fn a_click_selects_nothing() {
        let doc = open(text_page("some text"));
        let point = Point::new(80.0, 90.0);
        assert_eq!(drag(&doc, point, point), Selection::default());
        assert_eq!(
            drag(&open(pages(&[String::new()])), point, Point::default()),
            Selection::default()
        );
    }
}

mod navigating {
    use super::*;

    /// Three pages, an outline using every way to name a destination, and links.
    fn linked() -> PagedDocument {
        let mut builder = Builder::new();
        let far = builder.page("", LETTER, "");
        let annotations = format!(
            "/Annots [\
             << /Subtype /Link /Rect [72 700 172 712] /A << /S /URI /URI (https://example.com/a_b) >> >>\
             << /Subtype /Link /Rect [72 600 300 650] /Dest [{far} 0 R /XYZ 0 392 0]\
                /QuadPoints [200 650 300 650 200 638 300 638 72 632 150 632 72 620 150 620] >>\
             << /Subtype /Link /Rect [72 500 172 512] /Dest (chapter) >>\
             << /Subtype /Link /Rect [72 400 172 412] /Dest (nowhere) >>\
             << /Subtype /Text /Rect [0 0 10 10] >>]"
        );
        let first = builder.page("", LETTER, &annotations);
        let turned = builder.page("", LETTER, "/Rotate 90");
        let tree = builder.add(format!(
            "<< /Names [(chapter) << /D [{turned} 0 R /XYZ 100 500 0] >>] >>"
        ));
        let root = builder.add(Vec::new());
        // Items are numbered from `root` on, in order.
        let item = |offset: usize| root + offset;
        builder.add(format!(
            "<< /Title (Part) /First {} 0 R /Next {} 0 R >>",
            item(2),
            item(3)
        ));
        builder.add("<< /Title <FEFF00C40062> /Dest (chapter) >>");
        builder.add(format!(
            "<< /Title (Flat name) /A << /S /GoTo /D /old >> /Next {} 0 R >>",
            item(4)
        ));
        builder.add(format!(
            "<< /Title (Loop) /Dest [2 /Fit] /Next {} 0 R >>",
            item(1)
        ));
        let catalog = format!(
            "/Outlines << /First {} 0 R >> /Names << /Dests << /Kids [{tree} 0 R] >> >> \
             /Dests << /old [{far} 0 R /FitH 692] >>",
            item(1)
        );
        open(builder.finish(&[first, far, turned], &catalog))
    }

    #[test]
    fn the_outline_resolves_every_kind_of_destination() {
        let doc = linked();
        let entry = |title: &str, level, page, y| OutlineEntry {
            title: title.to_owned(),
            level,
            page,
            y,
        };
        assert_eq!(
            doc.outline(),
            [
                // A part without a destination leads to its first chapter. On
                // the turned page, distance from the top is distance along x.
                entry("Part", 0, 2, Some(100.0)),
                entry("\u{C4}b", 1, 2, Some(100.0)),
                entry("Flat name", 0, 1, Some(100.0)),
                // Its /Next points back to the start, which ends the walk.
                entry("Loop", 0, 2, None),
            ]
        );
    }

    #[test]
    fn links_lead_to_addresses_and_pages() {
        let links = linked().links(0);
        assert_eq!(
            links[0],
            Link {
                rect: Rect::new(72.0, 80.0, 172.0, 92.0),
                target: LinkTarget::Url("https://example.com/a_b".to_owned()),
            }
        );
        // One box for each line of a wrapped link.
        let wrapped = LinkTarget::Page {
            page: 1,
            x: Some(0.0),
            y: Some(400.0),
        };
        assert_eq!(links[1].rect, Rect::new(200.0, 142.0, 300.0, 154.0));
        assert_eq!(links[2].rect, Rect::new(72.0, 160.0, 150.0, 172.0));
        assert_eq!((&links[1].target, &links[2].target), (&wrapped, &wrapped));
        assert_eq!(
            links[3].target,
            LinkTarget::Page {
                page: 2,
                x: Some(500.0),
                y: Some(100.0)
            }
        );
        assert_eq!(
            links.len(),
            4,
            "dead links and other annotations are left out"
        );
    }

    /// A one-page document with an outline made of `items`, the first of which
    /// is object 7. The page is object 5.
    fn outlined(items: &[&str], extra: &str) -> PagedDocument {
        let mut builder = Builder::new();
        let page = builder.page("", LETTER, extra);
        let root = builder.add("<< /First 7 0 R >>");
        assert_eq!((page, root), (5, 6));
        for item in items {
            builder.add(*item);
        }
        open(builder.finish(&[page], "/Outlines 6 0 R"))
    }

    #[test]
    fn a_part_skips_children_that_lead_nowhere() {
        let doc = outlined(
            &[
                "<< /Title (Part) /First 8 0 R /Next 10 0 R >>",
                "<< /Title (Website) /A << /S /URI /URI (https://a.example) >> /Next 9 0 R >>",
                "<< /Title (Chapter) /Dest [5 0 R /XYZ 0 700 0] >>",
                "<< /Title (Empty part) /First 11 0 R /Next 12 0 R >>",
                "<< /Title (Dead end) >>",
                "<< /Title (Last) /Dest [5 0 R /Fit] >>",
            ],
            "",
        );
        let titles: Vec<&str> = doc.outline().iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["Part", "Chapter", "Last"]);
        assert_eq!(doc.outline()[0].y, Some(92.0));
    }

    #[test]
    fn a_height_without_a_side_means_nothing_on_a_turned_page() {
        let items = [
            "<< /Title (a) /Dest [5 0 R /FitH 700] /Next 8 0 R >>",
            "<< /Title (b) /Dest [5 0 R /XYZ null 700 null] /Next 9 0 R >>",
            "<< /Title (c) /Dest [5 0 R /XYZ 100 700 null] /Next 10 0 R >>",
            "<< /Title (d) /Dest [5 0 R /FitR 72 600 300 700] >>",
        ];
        for (turn, expected) in [
            (0, [Some(92.0), Some(92.0), Some(92.0), Some(92.0)]),
            (90, [None, None, Some(100.0), Some(72.0)]),
            (180, [Some(700.0), Some(700.0), Some(700.0), Some(600.0)]),
            (270, [None, None, Some(512.0), Some(312.0)]),
        ] {
            let doc = outlined(&items, &format!("/Rotate {turn}"));
            let heights: Vec<Option<f32>> = doc.outline().iter().map(|e| e.y).collect();
            assert_eq!(heights, expected, "turned by {turn}");
        }
    }

    #[test]
    fn a_dangling_name_does_not_hide_the_ones_after_it() {
        let mut builder = Builder::new();
        let page = builder.page(
            "",
            LETTER,
            "/Annots [<< /Subtype /Link /Rect [0 0 9 9] /Dest (z) >>]",
        );
        let catalog =
            format!("/Names << /Dests << /Names [(a) 999 0 R (z) [{page} 0 R /Fit]] >> >>");
        assert_eq!(open(builder.finish(&[page], &catalog)).links(0).len(), 1);
    }

    #[test]
    fn a_name_tree_that_contains_itself_ends() {
        let mut builder = Builder::new();
        let page = builder.page(
            "",
            LETTER,
            "/Annots [<< /Subtype /Link /Rect [0 0 9 9] /Dest (x) >>]",
        );
        let node = builder.add(Vec::new());
        builder.add(format!("<< /Kids [{node} 0 R {} 0 R] >>", node + 1));
        let catalog = format!("/Names << /Dests {} 0 R >>", node + 1);
        assert!(open(builder.finish(&[page], &catalog)).links(0).is_empty());
    }
}

mod drawing {
    use super::*;

    const NIGHT: Paper = Paper::Night {
        background: Rgb([20, 20, 40]),
        foreground: Rgb([230, 230, 210]),
    };

    fn at(image: &RgbaImage, x: u32, y: u32) -> [u8; 3] {
        let [color @ .., _] = image.get_pixel(x, y).0;
        color
    }

    fn close(actual: [u8; 3], expected: [u8; 3]) -> bool {
        actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3)
    }

    /// A black square and a red one on white, plus a dark photo.
    fn shapes() -> PagedDocument {
        let mut builder = Builder::new();
        let photo = builder.add_stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8",
            &[90, 60, 30, 90, 60, 30],
        );
        let page = builder.page(
            "0 0 0 rg 0 80 20 20 re f 1 0 0 rg 40 80 20 20 re f q 20 0 0 20 80 80 cm /I Do Q",
            "0 0 100 100",
            &format!("/Resources << /XObject << /I {photo} 0 R >> >>"),
        );
        open(builder.finish(&[page], ""))
    }

    #[test]
    fn paper_is_drawn_as_specified() {
        let image = shapes()
            .render(0, 200, &PageStyle::default())
            .expect("page should draw");
        assert_eq!(image.dimensions(), (200, 200));
        assert_eq!(at(&image, 20, 20), [0; 3]);
        assert_eq!(at(&image, 100, 20), [255, 0, 0]);
        assert_eq!(at(&image, 60, 20), [255; 3]);
        assert!(close(at(&image, 180, 20), [90, 60, 30]));
    }

    #[test]
    fn night_recolors_the_page_but_not_the_photo() {
        let style = PageStyle {
            paper: NIGHT,
            highlights: Vec::new(),
        };
        let image = shapes().render(0, 200, &style).expect("page should draw");
        assert!(close(at(&image, 60, 20), [20, 20, 40]), "paper");
        assert!(close(at(&image, 20, 20), [230, 230, 210]), "ink");
        let [r, g, b] = at(&image, 100, 20);
        assert!(
            r > 150 && r > g + 60 && r > b + 60,
            "red became {r} {g} {b}"
        );
        assert!(close(at(&image, 180, 20), [90, 60, 30]), "photo");
    }

    #[test]
    fn highlights_mark_their_area_and_keep_text_legible() {
        for paper in [Paper::Original, NIGHT] {
            let plain = PageStyle {
                paper,
                highlights: Vec::new(),
            };
            let marked = PageStyle {
                paper,
                highlights: vec![Highlight {
                    // Covers the right half of the black square and some paper.
                    rect: Rect::new(10.0, 0.0, 35.0, 20.0),
                    color: Rgba([255, 200, 0, 255]),
                }],
            };
            let doc = shapes();
            let before = doc.render(0, 200, &plain).expect("page should draw");
            let after = doc.render(0, 200, &marked).expect("page should draw");
            assert_eq!(at(&before, 10, 20), at(&after, 10, 20), "outside the mark");
            assert!(
                close(at(&after, 60, 20), [255, 200, 0]),
                "{:?}",
                at(&after, 60, 20)
            );
            assert!(
                close(at(&after, 30, 20), [0; 3]),
                "{:?}",
                at(&after, 30, 20)
            );
        }
    }

    #[test]
    fn highlights_keep_dark_text_on_a_darkish_ground() {
        let mut builder = Builder::new();
        // A black square on a gray bar.
        let content = "0.4 g 0 0 100 100 re f 0 g 20 80 20 20 re f";
        let page = builder.page(content, "0 0 100 100", "");
        let doc = open(builder.finish(&[page], ""));
        let style = PageStyle {
            paper: Paper::Original,
            highlights: vec![Highlight {
                rect: Rect::new(10.0, 0.0, 90.0, 20.0),
                color: Rgba([255, 200, 0, 160]),
            }],
        };
        let image = doc.render(0, 100, &style).expect("page should draw");
        let (ink, ground) = (at(&image, 30, 10), at(&image, 60, 10));
        assert!(ink[1].abs_diff(ground[1]) > 90, "{ink:?} on {ground:?}");
    }

    #[test]
    fn oversized_and_degenerate_requests_are_tamed() {
        let doc = open(text_page("hi"));
        assert_eq!(
            doc.render(0, 0, &PageStyle::default())
                .map(|i| i.width())
                .ok(),
            Some(1)
        );
        let boxes = [
            "0 0 1000000 1000000",
            "0 0 0 0",
            "0 0 0.001 5000",
            "5 5 1 1",
            "0 0 1e30 9",
            &format!("0 0 4{0} 4{0}", "0".repeat(38)),
            &format!("-3{0} 0 3{0} 10", "0".repeat(38)),
        ];
        for media_box in boxes {
            let mut builder = Builder::new();
            let page = builder.page(
                &show(1.0, 1.0, 9.0, "x"),
                media_box,
                "/Annots [<< /Subtype /Link /Rect [1 1 2 2] /Dest [5 0 R /XYZ 0 700 0] >>]",
            );
            if let Ok(doc) = PagedDocument::open(builder.finish(&[page], ""), None) {
                let (width, height) = doc.page_size(0);
                assert!(width.is_finite() && height.is_finite(), "{media_box}");
                let mut boxes: Vec<Rect> = doc.links(0).iter().map(|link| link.rect).collect();
                boxes.extend(doc.text(0).lines().map(|line| line.rect()));
                for rect in boxes {
                    let area = rect.width() * rect.height();
                    assert!(area.is_finite(), "{rect:?} on {media_box}");
                }
                if let Ok(image) = doc.render(0, 300, &PageStyle::default()) {
                    assert!(
                        image.width() <= 300 && image.height() <= 16_384,
                        "{media_box}"
                    );
                }
            }
        }
    }

    /// A page that draws one image, declared as 8 by 8 pixels, and says so.
    fn image_page(filter: &str, data: &[u8]) -> PagedDocument {
        let mut builder = Builder::new();
        let image = builder.add_stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceGray \
                 /BitsPerComponent 1 {filter}"
            ),
            data,
        );
        let trapped = builder.page(
            &format!(
                "{} q 9 0 0 9 0 0 cm /I Do Q",
                show(72.0, 700.0, 10.0, "still text")
            ),
            LETTER,
            &format!("/Resources << /Font << /F1 3 0 R >> /XObject << /I {image} 0 R >> >>"),
        );
        let fine = builder.page(&show(72.0, 700.0, 10.0, "fine"), LETTER, "");
        open(builder.finish(&[trapped, fine], ""))
    }

    /// A JBIG2 stream that holds nothing but the size of its page.
    fn jbig2(side: u32) -> Vec<u8> {
        let mut data = vec![0, 0, 0, 0, 0x30, 0, 1, 0, 0, 0, 19];
        for value in [side, side, 0, 0] {
            data.extend(value.to_be_bytes());
        }
        data.extend([0, 0, 0]);
        data
    }

    #[test]
    fn an_image_bomb_is_refused_and_the_rest_survives() {
        // Ninety-odd bytes of JPEG 2000 header declaring 8.1 gigapixels.
        let mut jpx = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 41, 0, 0];
        for value in [90_000_u32, 90_000, 0, 0, 90_000, 90_000, 0, 0] {
            jpx.extend(value.to_be_bytes());
        }
        jpx.extend([
            0, 1, 7, 1, 1, 0xFF, 0x52, 0, 12, 0, 0, 0, 1, 0, 5, 4, 4, 0, 0, 0xFF, 0xD9,
        ]);
        let fax = [0xFF; 16];
        let wide = "<< /K -1 /Columns 90000000 >>";
        for (filter, data) in [
            ("/Filter /JPXDecode".to_owned(), jpx),
            ("/Filter /JBIG2Decode".to_owned(), jbig2(20_000)),
            (
                format!("/Filter /CCITTFaxDecode /DecodeParms {wide}"),
                fax.to_vec(),
            ),
            (format!("/F /CCF /DP {wide}"), fax.to_vec()),
            (
                format!("/Filter [/ASCIIHexDecode /CCITTFaxDecode] /DecodeParms [999 0 R {wide}]"),
                b"FFFFFFFF>".to_vec(),
            ),
        ] {
            let doc = image_page(&filter, &data);
            let error = doc.render(0, 300, &PageStyle::default()).err();
            assert!(
                matches!(error, Some(SilkprintError::PdfPage { page: 1, .. })),
                "{filter}: {error:?}"
            );
            assert_eq!(doc.text(0).as_str(), "still text");
            assert!(doc.render(1, 300, &PageStyle::default()).is_ok());
        }
    }

    #[test]
    fn an_image_bomb_is_found_wherever_it_hides() {
        const BOMB: &str = "/Type /XObject /Subtype /Image /Width 90000 /Height 90000 \
                            /ColorSpace /DeviceGray /BitsPerComponent 1";
        let refused = |builder: Builder, page: usize| {
            let error = open(builder.finish(&[page], ""))
                .render(0, 100, &PageStyle::default())
                .err();
            // Failing later, by running out of time or memory, does not count.
            matches!(error, Some(SilkprintError::PdfPage { reason, .. })
                if reason.contains("90000x90000 image"))
        };

        // In the pattern that a stencil is painted with.
        let mut builder = Builder::new();
        let bomb = builder.add_stream(BOMB, b"x");
        let pattern = builder.add_stream(
            &format!(
                "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 50 50] \
                 /XStep 50 /YStep 50 /Resources << /XObject << /I {bomb} 0 R >> >>"
            ),
            b"40 0 0 40 0 0 cm /I Do",
        );
        let stencil = builder.add_stream(
            "/Type /XObject /Subtype /Image /ImageMask true /Width 8 /Height 8 \
             /BitsPerComponent 1",
            &[0; 8],
        );
        let page = builder.page(
            "/Pattern cs /P scn 90 0 0 90 0 0 cm /S Do",
            "0 0 100 100",
            &format!(
                "/Resources << /Pattern << /P {pattern} 0 R >> /XObject << /S {stencil} 0 R >> >>"
            ),
        );
        assert!(refused(builder, page), "pattern of a stencil");

        // In a mask that gives its size under the short names.
        let mut builder = Builder::new();
        let mask = builder.add_stream(
            "/Type /XObject /Subtype /Image /W 90000 /H 90000 /BPC 1 /ColorSpace /DeviceGray",
            b"x",
        );
        let image = builder.add_stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8 /SMask {mask} 0 R"
            ),
            b"x",
        );
        let page = builder.page(
            "90 0 0 90 0 0 cm /I Do",
            "0 0 100 100",
            &format!("/Resources << /XObject << /I {image} 0 R >> >>"),
        );
        assert!(refused(builder, page), "mask with short names");

        // Behind a name that means one image on the page and another in a form.
        let mut builder = Builder::new();
        let bomb = builder.add_stream(BOMB, b"x");
        let small = builder.add_stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray \
             /BitsPerComponent 8",
            b"x",
        );
        let glyph = builder.add_stream("", b"1000 0 d0 800 0 0 800 0 0 cm /I Do");
        let font = builder.add(format!(
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
             /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a {glyph} 0 R >> \
             /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>"
        ));
        let text = "BT /T 20 Tf 30 30 Td (a) Tj ET";
        let form = builder.add_stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources \
                 << /Font << /T {font} 0 R >> /XObject << /I {bomb} 0 R >> >>"
            ),
            text.as_bytes(),
        );
        let page = builder.page(
            &format!("{text} /F Do"),
            "0 0 100 100",
            &format!(
                "/Resources << /Font << /T {font} 0 R >> \
                 /XObject << /I {small} 0 R /F {form} 0 R >> >>"
            ),
        );
        assert!(refused(builder, page), "glyph under other resources");
    }

    #[test]
    fn emoji_keep_their_colors_at_night() {
        let heart = "\u{1F5A4}";
        let (pdf, _) = crate::render(heart, None, &crate::RenderOptions::default()).expect("a PDF");
        let doc = open(pdf.bytes);
        let style = PageStyle {
            paper: NIGHT,
            highlights: Vec::new(),
        };
        for width in [1_000, 3_000] {
            let day = doc.render(0, width, &PageStyle::default()).expect("a page");
            let night = doc.render(0, width, &style).expect("a page");
            // The other half has the number of the page.
            let half = (0..night.height() / 2).flat_map(|y| (0..width).map(move |x| (x, y)));
            let colors = half.map(|(x, y)| (at(&day, x, y), at(&night, x, y)));
            let paper = at(&day, 0, 0);
            let drawn: Vec<_> = colors.filter(|(day, _)| *day != paper).collect();
            let kept = drawn.iter().filter(|(day, night)| day == night).count();
            assert!(kept * 3 > drawn.len(), "{kept} of {}", drawn.len());
            // The page around a dark heart was light, and is gone.
            let rim = drawn.iter().filter(|(_, night)| night[0] > 120).count();
            assert!(rim * 200 < drawn.len(), "{rim} of {}", drawn.len());
        }
    }

    #[test]
    fn ordinary_images_are_drawn() {
        for (filter, data) in [
            ("/Filter /JBIG2Decode", jbig2(8)),
            (
                "/Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 8 >>",
                vec![0xFF; 16],
            ),
        ] {
            let drawn = image_page(filter, &data).render(0, 300, &PageStyle::default());
            assert!(drawn.is_ok(), "{filter}: {drawn:?}");
        }
    }

    #[test]
    fn threads_draw_at_the_same_time() {
        let doc = open(pages(&[two_columns(), two_columns(), two_columns()]));
        let reference = doc
            .render(0, 300, &PageStyle::default())
            .expect("page should draw");
        thread::scope(|scope| {
            for page in (0..3).cycle().take(24) {
                let (doc, reference) = (doc.clone(), &reference);
                scope.spawn(move || {
                    let image = doc.render(page, 300, &PageStyle::default());
                    assert_eq!(image.ok().as_ref(), Some(reference));
                });
            }
        });
    }

    #[test]
    fn a_page_that_draws_itself_ends() {
        let mut builder = Builder::new();
        // The form is the next object, so it can name itself.
        let form = builder.add(Vec::new()) + 1;
        builder.add_stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                 /Resources << /XObject << /X {form} 0 R >> >>"
            ),
            b"/X Do /X Do /X Do",
        );
        let page = builder.page(
            "/X Do",
            LETTER,
            &format!("/Resources << /XObject << /X {form} 0 R >> >>"),
        );
        let doc = open(builder.finish(&[page], ""));
        let started = Instant::now();
        let _ = doc.render(0, 100, &PageStyle::default());
        assert!(started.elapsed() < guard::PAGE_LIMIT + guard::SCAN_LIMIT + Duration::from_secs(5));
    }
}

mod reflowing {
    use super::*;
    use crate::render::pages::geometry::cast::count;

    #[test]
    fn an_address_stays_together_and_is_no_heading() {
        let title = show(150.0, 740.0, 24.0, "The Title Of It All")
            + &show(240.0, 690.0, 16.0, "Someone's Name")
            + &show(245.0, 670.0, 16.0, "Their Street 5")
            + &show(235.0, 650.0, 16.0, "12345 Their Town")
            + &show(238.0, 630.0, 16.0, "www.example.com");
        let body = show_lines(
            72.0,
            560.0,
            &["Then there is body text, a lot smaller and much longer than that."; 8],
        );
        let markdown = open(pages(&[title + &body]))
            .reflow()
            .expect("pages should be readable")
            .markdown;
        let blocks: Vec<&str> = markdown.split("\n\n").collect();
        assert_eq!(blocks[0], "# The Title Of It All");
        assert_eq!(
            blocks[1],
            "Someone's Name\\\nTheir Street 5\\\n12345 Their Town\\\nwww.example.com"
        );
    }

    #[test]
    fn announcements_in_large_type_are_not_headings() {
        let body = "Prose that goes all the way across the page to show how wide it is.";
        let page = show(
            72.0,
            740.0,
            14.0,
            "Permission is granted to reproduce the tables of",
        ) + &show(
            100.0,
            724.0,
            14.0,
            "this paper solely for use in journalistic or",
        ) + &show(220.0, 708.0, 14.0, "scholarly works.")
            + &show(200.0, 660.0, 14.0, "A Title")
            + &show_lines(72.0, 600.0, &[body; 6]);
        let markdown = open(pages(&[page]))
            .reflow()
            .expect("pages should be readable")
            .markdown;
        let expected = "Permission is granted to reproduce the tables of this paper solely for use \
                        in journalistic or scholarly works.\n\n# A Title\n";
        assert!(markdown.starts_with(expected), "{markdown}");
    }

    #[test]
    fn names_below_each_other_are_not_a_paragraph() {
        let names = [
            "Ada Lovelace",
            "Grace Hopper",
            "Alan Turing",
            "Mary Shaw",
            "Karen Jones",
            "Barbara Liskov",
            "Edsger Dijkstra",
        ];
        let page = show_lines(72.0, 700.0, &names)
            + &show_lines(
                72.0,
                500.0,
                &["Prose that goes all the way across the page to show how wide it is."; 4],
            );
        let markdown = open(pages(&[page]))
            .reflow()
            .expect("pages should be readable")
            .markdown;
        assert!(markdown.starts_with(&names.join("\\\n")), "{markdown}");
    }

    #[test]
    fn columns_become_paragraphs() {
        let markdown = open(pages(&[two_columns()]))
            .reflow()
            .expect("pages should be readable")
            .markdown;
        let (title, body) = markdown.split_once("\n\n").unwrap_or_default();
        assert_eq!(title, "# A Title Across Both Columns");
        assert!(
            body.starts_with("The left column begins the story and carries"),
            "{body}"
        );
        assert!(body.contains("Hyphenation is common in such"), "{body}");
        assert!(
            body.contains("where it is finished without a break."),
            "{body}"
        );
        assert_eq!(
            body.trim_end()
                .lines()
                .filter(|line| !line.is_empty())
                .count(),
            1,
            "{body}"
        );
    }

    #[test]
    fn running_heads_and_page_numbers_go_and_sentences_continue() {
        let page = |number: u8, lines: &[&str]| {
            show(72.0, 760.0, 8.0, "Annual Report")
                + &show(500.0, 760.0, 8.0, &format!("Section {number}"))
                + &show_lines(72.0, 700.0, lines)
                + &show(300.0, 30.0, 8.0, &format!("{}", number + 11))
        };
        let markdown = open(pages(&[
            page(
                1,
                &[
                    "The first page ends in the middle of a sentence that",
                    "is long enough to fill its lines and then goes",
                ],
            ),
            page(
                2,
                &[
                    "on after the break. A new sentence follows on the",
                    "second page and is complete.",
                ],
            ),
            page(3, &["Another paragraph sits alone on the third page."]),
        ]))
        .reflow()
        .expect("pages should be readable")
        .markdown;
        assert_eq!(
            markdown,
            "The first page ends in the middle of a sentence that is long enough to fill its lines \
             and then goes on after the break. A new sentence follows on the second page and is \
             complete.\n\nAnother paragraph sits alone on the third page.\n"
        );
    }

    fn body(top: f32) -> String {
        show_lines(
            72.0,
            top,
            &[
                "This is an ordinary paragraph of body text that is long enough",
                "to be the main text of the page, so that the size of the body",
                "type is known.",
            ],
        )
    }

    fn reflowed(contents: &[String]) -> String {
        open(pages(contents))
            .reflow()
            .expect("pages should be readable")
            .markdown
    }

    #[test]
    fn titles_that_count_up_with_the_pages_stay() {
        let chapters: Vec<String> = (1..=5)
            .map(|n| show(72.0, 700.0, 20.0, &format!("Chapter {n}")) + &body(640.0))
            .collect();
        let markdown = reflowed(&chapters);
        for n in 1..=5 {
            assert!(markdown.contains(&format!("# Chapter {n}\n")), "{markdown}");
        }

        let sections = ["1 Introduction", "2 Methods"];
        for size in [18.0, 10.0] {
            let markdown =
                reflowed(&sections.map(|title| show(72.0, 700.0, size, title) + &body(640.0)));
            for title in sections {
                assert!(markdown.contains(title), "{markdown}");
            }
        }
    }

    #[test]
    fn a_large_title_on_several_pages_is_kept_at_least_once() {
        let slide = |title: &str, text: &str| show(72.0, 730.0, 16.0, title) + &body(500.0) + text;
        let slides = [
            slide("Results", &show(72.0, 300.0, 10.0, "Alpha comes first.")),
            slide("Results", &show(72.0, 300.0, 10.0, "Beta comes second.")),
            slide("Results", &show(72.0, 300.0, 10.0, "Gamma comes third.")),
            slide("Outlook", &show(72.0, 300.0, 10.0, "Delta comes last.")),
        ];
        let markdown = reflowed(&slides);
        assert_eq!(markdown.matches("# Results\n").count(), 1, "{markdown}");
        assert!(markdown.contains("# Outlook\n"), "{markdown}");
    }

    #[test]
    fn tables_that_fill_the_page_keep_every_row() {
        let rows = |page: usize| {
            (0..55).fold(String::new(), |out, row| {
                let (number, y) = (page * 55 + row, 720.0 - count(row) * 12.0);
                out + &show(72.0, y, 10.0, &format!("{}", 1001 + number))
                    + &show(200.0, y, 10.0, &format!("{}", 7001 + number))
                    + &show(330.0, y, 10.0, &format!("{}", 9001 + number))
            })
        };
        let markdown = reflowed(&[rows(0), rows(1), rows(2)]);
        for number in 0..165 {
            for column in [1001, 7001, 9001] {
                let cell = format!("{}", column + number);
                assert!(markdown.contains(&cell), "{cell} is missing");
            }
        }
    }

    #[test]
    fn headers_go_whichever_way_they_change() {
        // The section changes on every page, and the number changes sides.
        let sections = ["Birds", "Fish", "Moss", "Rocks", "Rivers", "Clouds"];
        let book: Vec<String> = sections
            .iter()
            .enumerate()
            .map(|(at, section)| {
                let header = match at % 2 {
                    0 => format!("Field Notes, {section} {}", at + 7),
                    _ => format!("{} Field Notes, {section}", at + 7),
                };
                show(72.0, 760.0, 8.0, &header) + &body(690.0)
            })
            .collect();
        let markdown = reflowed(&book);
        assert!(!markdown.contains("Field Notes"), "{markdown}");

        // A counter that stands still and skips ahead, next to a date.
        let slides: Vec<String> = [1, 2, 3, 3, 4, 7, 12, 20]
            .iter()
            .map(|slide| {
                let footer = format!("A. Speaker, June 12, 2013 {slide} / 20");
                body(690.0) + &show(72.0, 30.0, 8.0, &footer)
            })
            .collect();
        let markdown = reflowed(&slides);
        assert!(!markdown.contains("Speaker"), "{markdown}");
    }

    #[test]
    fn a_table_of_contents_keeps_its_first_row() {
        // By chance, the page starts with the chapter of the same number.
        let contents: Vec<String> = (1..=6)
            .map(|chapter| {
                let row = |part: usize| {
                    let title = format!("{chapter}.{part} Part {part} of {chapter} ");
                    format!("{title:.<60} {}", 20 * chapter + part)
                };
                (0..8).fold(String::new(), |out, part| {
                    out + &show(72.0, 740.0 - 24.0 * count(part), 10.0, &row(part))
                })
            })
            .collect();
        let markdown = reflowed(&contents);
        for chapter in 1..=6 {
            for part in 0..8 {
                let row = format!("Part {part} of {chapter}");
                assert!(markdown.contains(&row), "{row} is missing in {markdown}");
            }
        }
    }

    #[test]
    fn a_title_the_outline_lists_is_not_a_running_head() {
        // Same size as the body, and in the same place on three pages.
        let mut builder = Builder::new();
        let titles = ["Notes", "Notes", "Notes"];
        let pages: Vec<usize> = titles
            .iter()
            .map(|title| builder.page(&(show(72.0, 730.0, 10.0, title) + &body(690.0)), LETTER, ""))
            .collect();
        let entry = builder.add(format!(
            "<< /Title (Notes) /Dest [{} 0 R /Fit] >>",
            pages[1]
        ));
        let catalog = format!("/Outlines << /First {entry} 0 R >>");
        let markdown = open(builder.finish(&pages, &catalog))
            .reflow()
            .expect("pages should be readable")
            .markdown;
        assert_eq!(markdown.matches("Notes").count(), 1, "{markdown}");
        assert!(markdown.contains("# Notes\n"), "{markdown}");
    }

    #[test]
    fn lists_keep_their_items_and_nesting() {
        let bullet = |x: f32, y: f32, text: &str| {
            format!("BT /F1 10 Tf {x} {y} Td (\\225) Tj ET\n") + &show(x + 10.0, y, 10.0, text)
        };
        let content = show(72.0, 700.0, 10.0, "Things to bring on the trip:")
            + &bullet(80.0, 686.0, "a tent")
            + &bullet(98.0, 674.0, "with pegs")
            + &bullet(80.0, 662.0, "water")
            + &show(72.0, 640.0, 10.0, "1. wake up early")
            + &show(72.0, 628.0, 10.0, "2. leave");
        assert_eq!(
            open(pages(&[content]))
                .reflow()
                .expect("pages should be readable")
                .markdown,
            "Things to bring on the trip:\n\n- a tent\n  - with pegs\n- water\n1. wake up early\n2. leave\n"
        );
    }

    #[test]
    fn compound_words_keep_their_hyphen() {
        let content = show_lines(
            72.0,
            700.0,
            &[
                "This well-known example shows that a well-",
                "known word keeps its hyphen, while a bro-",
                "ken one loses it, because nothing else in",
                "the text is spelled like the former, but the",
                "latter is.",
            ],
        );
        let markdown = open(pages(&[content]))
            .reflow()
            .expect("pages should be readable")
            .markdown;
        assert!(
            markdown.contains("that a well-known word keeps"),
            "{markdown}"
        );
        assert!(markdown.contains("while a broken one"), "{markdown}");
    }

    #[test]
    fn the_result_reads_back_as_the_same_text() {
        let tricky = [
            "# not a heading",
            "1984. Not a list, but a year",
            "- - -",
            "a *b* _c_ `d` [e](f) <g> ~h~ ^i^ $j$ ==k== :heart: |l| \\ & &amp;",
            "[[wiki]] and [^1] and ![x](y)",
            "see https://example.com/a_b_c for more",
        ];
        for line in tricky {
            let markdown = open(text_page(line))
                .reflow()
                .expect("pages should be readable")
                .markdown;
            let arena = comrak::Arena::new();
            let root = crate::render::markdown::parse(&arena, &markdown);
            let mut plain = String::new();
            for node in root.descendants() {
                match &node.data.borrow().value {
                    comrak::nodes::NodeValue::Text(text) => plain.push_str(text),
                    comrak::nodes::NodeValue::Document
                    | comrak::nodes::NodeValue::Paragraph
                    | comrak::nodes::NodeValue::Link(_) => {}
                    other => panic!("{line:?} became {other:?} via {markdown:?}"),
                }
            }
            assert_eq!(plain, line, "via {markdown:?}");
        }
    }

    #[test]
    fn web_addresses_wrap_without_a_gap() {
        let filler = "The measurements were repeated on three evenings by two people who";
        let reflowed = |lines: [&str; 4]| {
            let page = show_lines(72.0, 700.0, &lines);
            open(pages(&[page])).reflow().expect("text").markdown
        };
        let cut = reflowed([
            filler,
            "wrote it all down at https://example.org/papers/measurements-in-the",
            "-field/2024/notes.html for anyone who would like to take a closer look",
            "at them.",
        ]);
        assert!(
            cut.contains(
                "https://example.org/papers/measurements-in-the-field/2024/notes.html for"
            ),
            "{cut}"
        );
        let whole = reflowed([
            filler,
            "wrote it all down at https://example.org/papers/measurements-in-the",
            "evenings for anyone who would like to take a much closer look at what",
            "they saw.",
        ]);
        assert!(whole.contains("measurements-in-the evenings"), "{whole}");
    }

    #[test]
    fn initials_are_not_list_items() {
        let page = show_lines(
            72.0,
            700.0,
            &[
                "M. Murati, K. Mayer, P. Welinder, B. McGrew, D. Amodei, S. McCandlish,",
                "W. Zaremba, and the rest of the people who worked on this. Evaluating",
                "K. Mayer again on somewhat larger language models trained on code.",
            ],
        );
        let markdown = open(pages(&[page])).reflow().expect("text").markdown;
        assert_eq!(markdown.trim().lines().count(), 1, "{markdown}");
        assert!(markdown.contains("McCandlish, W. Zaremba"), "{markdown}");
    }

    #[test]
    fn reflow_knows_where_each_page_starts() {
        let reflowed = open(pages(&[
            show(72.0, 700.0, 10.0, "The first page says this."),
            String::new(),
            show(72.0, 700.0, 10.0, "Things to bring on the trip:")
                + &show(90.0, 688.0, 10.0, "1. a tent"),
            show(90.0, 700.0, 10.0, "2. water") + &show(72.0, 660.0, 10.0, "Then we left."),
        ]))
        .reflow()
        .expect("pages should be readable");
        let lines: Vec<&str> = reflowed.markdown.lines().collect();
        let starts: Vec<&str> = reflowed
            .page_lines
            .iter()
            .map(|line| lines[line - 1])
            .collect();
        assert_eq!(
            starts,
            [
                "The first page says this.",
                "Things to bring on the trip:",
                "Things to bring on the trip:",
                "2. water",
            ]
        );
    }

    #[test]
    fn documents_without_text_reflow_to_nothing() {
        assert_eq!(
            open(pages(&[String::new(), String::new()]))
                .reflow()
                .expect("pages should be readable")
                .markdown,
            ""
        );
    }

    #[test]
    fn our_own_documents_survive_the_round_trip() {
        let source = "# Field Notes\n\nA paragraph that is long enough to wrap at least once when it \
                      is set on a page, so that joining lines is tested as well as finding them.\n\n\
                      ## Birds\n\n- heron\n- kingfisher\n\n```\nlet x = 1;\n    let y = 2;\n```\n\n\
                      See [the site](https://example.com).\n";
        let (pdf, _) = crate::render(source, None, &crate::RenderOptions::default())
            .expect("document should render");
        let doc = open(pdf.bytes);
        let markdown = doc.reflow().expect("pages should be readable").markdown;
        for expected in [
            "# Field Notes\n",
            "wrap at least once when it is set on a page, so that joining lines",
            "## Birds\n",
            "- heron\n- kingfisher\n",
            "```\nlet x = 1;\n    let y = 2;\n```",
        ] {
            assert!(
                markdown.contains(expected),
                "missing {expected:?} in:\n{markdown}"
            );
        }
        let has_link =
            |link: &Link| link.target == LinkTarget::Url("https://example.com".to_owned());
        assert!((0..doc.page_count()).any(|page| doc.links(page).iter().any(has_link)));
        assert!(
            doc.outline()
                .iter()
                .any(|entry| entry.title == "Birds" && entry.level == 1)
        );
    }
}

mod failures {
    use std::sync::OnceLock;

    use super::super::remember;
    use super::super::worker::Failure;

    #[test]
    fn being_out_of_workers_is_not_remembered() {
        let slot = OnceLock::new();
        assert_eq!(remember(&slot, "it", || Err(Failure::Unresponsive)), None);
        assert_eq!(remember(&slot, "it", || Ok(7)), Some(&7));
        assert_eq!(remember(&slot, "it", || Ok(8)), Some(&7));
    }

    #[test]
    fn a_broken_document_is_not_read_twice() {
        let slot = OnceLock::new();
        assert_eq!(remember(&slot, "it", || Err(Failure::TimedOut)), Some(&0));
        assert_eq!(remember(&slot, "it", || Ok(7)), Some(&0));
    }
}

mod right_to_left {
    use super::super::fixtures::glyph_page;
    use super::*;

    /// The glyphs of a line as they are printed, left to right, one per letter.
    fn printed(parts: &[(&'static str, bool)]) -> Vec<&'static str> {
        parts
            .iter()
            .flat_map(|(text, is_rtl)| {
                let mut letters: Vec<&str> = text.split_inclusive(|_| true).collect();
                if *is_rtl {
                    letters.reverse();
                }
                letters
            })
            .collect()
    }

    #[test]
    fn numbers_inside_a_word_keep_their_direction() {
        for (line, expected) in [
            (
                printed(&[("1948", false), ("\u{5D1}-", true)]),
                "\u{5D1}-1948",
            ),
            (
                printed(&[("12.50", false), ("\u{5D1}", true)]),
                "\u{5D1}12.50",
            ),
            (
                printed(&[("\u{661}\u{669}\u{664}\u{668}", false)]),
                "\u{661}\u{669}\u{664}\u{668}",
            ),
        ] {
            let doc = open(glyph_page(&[line]));
            assert_eq!(doc.text(0).as_str(), expected);
            assert_eq!(doc.text(0).search(expected).len(), 1);
        }
        let doc = open(glyph_page(&[printed(&[
            ("1948", false),
            ("\u{5D1}-", true),
        ])]));
        assert_eq!(doc.text(0).search("1948").len(), 1);
    }

    #[test]
    fn a_ligature_reads_in_order() {
        // Salaam, whose lam and alef share a glyph.
        let salaam = "\u{627}\u{644}\u{633}\u{644}\u{627}\u{645}";
        for ligature in ["\u{644}\u{627}", "\u{FEFC}"] {
            let line = vec!["\u{645}", ligature, "\u{633}", "\u{644}", "\u{627}"];
            let doc = open(glyph_page(&[line]));
            assert_eq!(doc.text(0).as_str(), salaam);
            assert_eq!(doc.text(0).search(salaam).len(), 1);
        }
    }

    #[test]
    fn a_drag_inside_a_latin_word_selects_part_of_it() {
        let line = printed(&[
            ("\u{5E2}\u{5D5}\u{5DC}\u{5DD}", true),
            (" wonderful ", false),
            ("\u{5E9}\u{5DC}\u{5D5}\u{5DD}", true),
        ]);
        let doc = open(glyph_page(&[line]));
        assert_eq!(
            doc.text(0).as_str(),
            "\u{5E9}\u{5DC}\u{5D5}\u{5DD} wonderful \u{5E2}\u{5D5}\u{5DC}\u{5DD}"
        );
        // "wonderful" starts at the sixth cell, "ond" one further in.
        let left = 72.0 + 5.0 * 6.0;
        let drag = |from: f32, to: f32| {
            super::drag(&doc, Point::new(from, 90.0), Point::new(to, 90.0)).text
        };
        assert_eq!(drag(left + 6.0, left + 24.0), "ond");
        assert_eq!(drag(left + 24.0, left + 6.0), "ond");
        // The line is read from the right, so it begins beyond that end.
        assert_eq!(drag(900.0, -900.0), doc.text(0).as_str());
        // The Hebrew word at the right end, from its first letter leftwards.
        let right = 72.0 + 19.0 * 6.0;
        assert_eq!(drag(right, right - 12.0), "\u{5E9}\u{5DC}");
    }

    #[test]
    fn case_folding_finds_letters_that_change_shape() {
        let doc = open(glyph_page(&[printed(&[("\u{130}STANBUL", false)])]));
        assert_eq!(doc.text(0).search("istanbul").len(), 1);
        let doc = open(glyph_page(&[printed(&[(
            "\u{39F}\u{394}\u{39F}\u{3A3}",
            false,
        )])]));
        assert_eq!(doc.text(0).search("\u{3BF}\u{3B4}\u{3BF}\u{3C2}").len(), 1);
    }
}

mod figures {
    use std::fmt::Write as _;

    use super::*;
    use crate::render::pages::Figure;

    /// A caption, a plot with labels on its axis above it, and prose around.
    fn plot() -> String {
        show_lines(
            72.0,
            740.0,
            &[
                "Prose before the figure that runs all the way across the page",
                "so that it cannot be taken for a label of anything at all.",
            ],
        ) + "0 0 1 RG 2 w 100 500 m 150 560 200 540 250 600 c S \n\
             100 500 m 160 520 l S 160 520 m 200 610 l S 200 610 m 300 640 l S \n\
             0 0 0 RG 1 w 100 500 m 100 650 l S 100 500 m 300 500 l S \n"
            + &show(88.0, 500.0, 7.0, "0")
            + &show(82.0, 640.0, 7.0, "150")
            + &show(180.0, 490.0, 7.0, "Steps")
            + &show(72.0, 460.0, 10.0, "Figure 1: How it went.")
            + &show_lines(
                72.0,
                430.0,
                &[
                    "Prose after the figure that runs all the way across the page",
                    "so that it cannot be taken for a label of anything at all.",
                ],
            )
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::as_conversions
    )]
    fn to_px(value: f32) -> u32 {
        value.round() as u32
    }

    fn reflow(page: String) -> (PagedDocument, Reflowed) {
        let doc = open(pages(&[page]));
        let text = doc.reflow().expect("pages should be readable");
        (doc, text)
    }

    #[test]
    fn a_plot_is_a_picture_between_the_paragraphs_around_it() {
        let (_, text) = reflow(plot());
        let blocks: Vec<&str> = text.markdown.trim_end().split("\n\n").collect();
        assert_eq!(blocks.len(), 4, "{blocks:#?}");
        assert!(blocks[0].starts_with("Prose before"), "{blocks:#?}");
        assert_eq!(blocks[1], "![figure on page 1](figure:0)");
        assert_eq!(blocks[2], "Figure 1: How it went.");
        assert!(blocks[3].starts_with("Prose after"), "{blocks:#?}");

        // The labels are part of the picture.
        let [Figure { page: 0, rect }] = text.figures[..] else {
            panic!("{:?}", text.figures);
        };
        assert!(rect.x0 < 86.0 && rect.x1 > 300.0, "{rect:?}");
        assert!(
            rect.y0 < 792.0 - 640.0 && rect.y1 > 792.0 - 492.0,
            "{rect:?}"
        );
        assert!(rect.y1 < 792.0 - 470.0, "without the caption: {rect:?}");
    }

    #[test]
    fn a_figure_is_drawn_on_its_own() {
        let (doc, text) = reflow(plot());
        let figure = text.figures[0];
        let image = doc
            .render_figure(&figure, 400, Paper::Original)
            .expect("the page should draw");
        assert!(image.width().abs_diff(400) <= 1, "{}", image.width());
        let aspect = figure.rect.height() / figure.rect.width();
        assert!(image.height().abs_diff(to_px(400.0 * aspect)) <= 2);
        let blue = image
            .pixels()
            .filter(|pixel| pixel.0[2] > 200 && pixel.0[0] < 60)
            .count();
        assert!(blue > 300, "{blue} blue pixels");
    }

    /// The outline of a box with rounded corners, `inset` from its edge.
    fn rounded(inset: f32) -> String {
        let (left, right) = (60.0 + inset, 510.0 - inset);
        let (bottom, top) = (600.0 + inset, 730.0 - inset);
        format!(
            "{left} {b} m {left} {t} l {left} {top} {l} {top} {l} {top} c {r} {top} l \
             {right} {top} {right} {t} {right} {t} c {right} {b} l \
             {right} {bottom} {r} {bottom} {r} {bottom} c {l} {bottom} l \
             {left} {bottom} {left} {b} {left} {b} c h ",
            b = bottom + 10.0,
            t = top - 10.0,
            l = left + 10.0,
            r = right - 10.0,
        )
    }

    /// What a PDF made from this Markdown reads like.
    fn round_trip(markdown: &str, theme: &str) -> Reflowed {
        let options = crate::RenderOptions {
            theme: crate::ThemeSource::BuiltIn(theme.to_string()),
            ..crate::RenderOptions::default()
        };
        let (pdf, _) = crate::render(markdown, None, &options).expect("a PDF");
        open(pdf.bytes).reflow().expect("pages should be readable")
    }

    #[test]
    fn code_and_notes_are_never_taken_for_drawings() {
        let table = "| Key | Use |\n|--|--|\n| `ONE` | down |\n| `TWO` | up |\n| `THREE` | on |\n";
        let code = "```sh\necho FOUR\n```\n\n```sh\necho FIVE\n```\n";
        let notes =
            "> [!NOTE]\n> SIX.\n\n> [!TIP]\n> SEVEN.\n>\n> ```sh\n> echo NINE\n> ```\n\n> EIGHT.\n";
        let page = [table, code, notes, table].join("\n");
        for theme in ["silkcircuit-dawn", "academic", "nord", "typewriter", "noir"] {
            let text = round_trip(&page, theme);
            assert_eq!(text.figures, [], "{theme}");
            for word in [
                "ONE", "THREE", "FOUR", "FIVE", "SIX", "SEVEN", "EIGHT", "NINE",
            ] {
                assert!(text.markdown.contains(word), "{theme}: {word}");
            }
        }
    }

    #[test]
    fn a_chart_keeps_to_itself() {
        let chart = "```mermaid\nflowchart LR\n a[Open it] --> b(Read) --> c{Fine?}\n\
             c --> d[Show it]\n c --> e[Tell the author]\n```\n";
        let plain = "```mermaid\nflowchart LR\n a[ABOVE] --- b[BELOW] --- c[INSIDE]\n```\n";
        let table = "| Key | Use |\n|--|--|\n| ONE | down |\n| TWO | up |\n";
        let code = "```sh\necho FOUR\n```\n";
        let page = [table, chart, code, plain, table].join("\n");
        for theme in ["silkcircuit-dawn", "academic", "nord", "typewriter"] {
            let text = round_trip(&page, theme);
            assert_eq!(text.figures.len(), 2, "{theme}");
            let count = |word: &str| text.markdown.matches(word).count();
            assert_eq!(
                (count("ONE"), count("TWO"), count("FOUR")),
                (2, 2, 1),
                "{theme}: {}",
                text.markdown
            );
            assert_eq!(count("INSIDE"), 0, "{theme}: labels are in the picture");
        }
    }

    #[test]
    fn a_rounded_box_is_a_figure_only_when_it_is_empty() {
        // A fill, an outline, and a thick left edge, which is curved as well.
        let edge = "61 612 m 60 660 60 670 61 718 c 64 718 l 63 670 63 660 64 612 c h f ";
        let boxed = format!("0.9 g {}f 0 G {}S {edge}0 g ", rounded(0.0), rounded(0.5));
        let (_, text) = reflow(boxed.clone() + &show(80.0, 670.0, 10.0, "cargo install"));
        assert_eq!(text.figures, []);
        assert!(text.markdown.contains("cargo install"), "{}", text.markdown);

        let (_, text) = reflow(boxed);
        assert_eq!(text.figures.len(), 1);
    }

    #[test]
    fn tables_and_boxes_around_text_are_not_figures() {
        let mut table = String::from("1 w ");
        for row in 0_u8..6 {
            let y = 700.0 - f32::from(row) * 20.0;
            let _ = write!(table, "72 {y} m 400 {y} l S ");
        }
        for column in 0_u8..5 {
            let x = 72.0 + f32::from(column) * 82.0;
            let _ = write!(table, "{x} 600 m {x} 700 l S ");
        }
        for row in 0_u8..5 {
            for column in 0_u8..4 {
                let (x, y) = (f32::from(column) * 82.0, f32::from(row) * 20.0);
                table += &show(80.0 + x, 686.0 - y, 10.0, &format!("{row}{column}"));
            }
        }
        let (_, text) = reflow(table);
        assert_eq!(text.figures, []);
        assert!(text.markdown.contains("43"), "{}", text.markdown);

        // Boxes with rounded corners, around a lot of text and very little.
        for (bottom, lines) in [(630, 6), (700, 1)] {
            let note = format!(
                "1 w 60 {} m 60 720 l 60 730 70 730 80 730 c 500 730 l 510 730 510 720 \
                 510 710 c 510 {bottom} l S ",
                bottom + 10
            )
            .repeat(4)
                + &show_lines(
                    72.0,
                    710.0,
                    &vec!["A note in a box with rounded corners, which is made of curves"; lines],
                );
            let (_, text) = reflow(note);
            assert_eq!(text.figures, []);
            assert!(
                text.markdown.starts_with("A note in a box"),
                "{}",
                text.markdown
            );
        }
    }
}
