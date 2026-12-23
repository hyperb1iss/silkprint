//! Keeps pictures whole when something is drawn on top of them.
//!
//! With kitty's protocol a picture is made of placeholder characters, one per
//! cell. Only the first of each row says which row it is, and the others count
//! on from their left neighbor, so covering one cell would lose the rest of
//! the row. The picture's data travels in its very first cell, so covering
//! that one would lose all of it.

use std::num::NonZeroU16;

use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::widgets::Widget as _;
use ratatui_image::sliced::{SignedPosition, SlicedImage, SlicedProtocol};

const PLACEHOLDER: char = '\u{10eeee}';

/// Pictures drawn this frame.
#[derive(Debug, Default)]
pub(super) struct Placeholders {
    placed: Vec<Placed>,
    /// Data of pictures the terminal hasn't seen yet.
    uploads: String,
}

#[derive(Debug)]
struct Placed {
    area: Rect,
    /// Rows of the picture above `area`.
    above: u16,
    /// The part of the picture's number that is a character.
    number: char,
}

impl Placeholders {
    /// Draw a picture into `area`, leaving out its first rows.
    pub(super) fn draw(
        &mut self,
        picture: &SlicedProtocol,
        area: Rect,
        above: u16,
        buf: &mut Buffer,
    ) {
        let size = picture.size();
        let area = Rect {
            width: area.width.min(size.width),
            height: area.height.min(size.height.saturating_sub(above)),
            ..area
        };
        if area.is_empty() {
            return;
        }
        let up = i16::try_from(above).unwrap_or(i16::MAX);
        SlicedImage::new(picture, SignedPosition::from((0, -up))).render(area, buf);
        let first = &mut buf[area.as_position()];
        let Some(start) = first.symbol().rfind(PLACEHOLDER) else {
            return;
        };
        let (upload, symbol) = first.symbol().split_at(start);
        self.uploads.push_str(upload);
        let Some(number) = symbol.chars().nth(3) else {
            return;
        };
        let symbol = symbol.to_string();
        first.set_symbol(&symbol);
        self.placed.push(Placed {
            area,
            above,
            number,
        });
    }

    /// Repair what was covered. Nothing may be drawn after this.
    pub(super) fn finish(&mut self, buf: &mut Buffer) {
        for picture in self.placed.drain(..) {
            for y in 0..picture.area.height {
                let Some(row) = diacritic(picture.above + y) else {
                    break;
                };
                let mut lost = false;
                for x in 0..picture.area.width {
                    let cell = &mut buf[(picture.area.x + x, picture.area.y + y)];
                    if !cell.symbol().starts_with(PLACEHOLDER) {
                        lost = true;
                        // What covers it may be wider than a placeholder.
                        if matches!(cell.diff_option, CellDiffOption::ForcedWidth(_)) {
                            cell.set_diff_option(CellDiffOption::None);
                        }
                    } else if std::mem::take(&mut lost)
                        && let Some(col) = diacritic(x)
                    {
                        let number = picture.number;
                        cell.set_symbol(&format!("{PLACEHOLDER}{row}{col}{number}"));
                    }
                }
            }
        }
        if !self.uploads.is_empty() {
            let corner = buf.area.as_position();
            let first = &mut buf[corner];
            self.uploads.push_str(first.symbol());
            first
                .set_symbol(&self.uploads)
                .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::MIN));
            self.uploads.clear();
        }
    }
}

/// The mark that stands for a row or column.
fn diacritic(number: u16) -> Option<char> {
    let mut left = u32::from(number);
    MARKS.iter().find_map(|(first, last)| {
        let count = u32::from(*last) - u32::from(*first) + 1;
        if left < count {
            return char::from_u32(u32::from(*first) + left);
        }
        left -= count;
        None
    })
}

/// From kitty's `rowcolumn-diacritics.txt`, as ranges.
#[rustfmt::skip]
const MARKS: &[(char, char)] = &[
    ('\u{305}', '\u{305}'),
    ('\u{30d}', '\u{30e}'),
    ('\u{310}', '\u{310}'),
    ('\u{312}', '\u{312}'),
    ('\u{33d}', '\u{33f}'),
    ('\u{346}', '\u{346}'),
    ('\u{34a}', '\u{34c}'),
    ('\u{350}', '\u{352}'),
    ('\u{357}', '\u{357}'),
    ('\u{35b}', '\u{35b}'),
    ('\u{363}', '\u{36f}'),
    ('\u{483}', '\u{487}'),
    ('\u{592}', '\u{595}'),
    ('\u{597}', '\u{599}'),
    ('\u{59c}', '\u{5a1}'),
    ('\u{5a8}', '\u{5a9}'),
    ('\u{5ab}', '\u{5ac}'),
    ('\u{5af}', '\u{5af}'),
    ('\u{5c4}', '\u{5c4}'),
    ('\u{610}', '\u{617}'),
    ('\u{657}', '\u{65b}'),
    ('\u{65d}', '\u{65e}'),
    ('\u{6d6}', '\u{6dc}'),
    ('\u{6df}', '\u{6e2}'),
    ('\u{6e4}', '\u{6e4}'),
    ('\u{6e7}', '\u{6e8}'),
    ('\u{6eb}', '\u{6ec}'),
    ('\u{730}', '\u{730}'),
    ('\u{732}', '\u{733}'),
    ('\u{735}', '\u{736}'),
    ('\u{73a}', '\u{73a}'),
    ('\u{73d}', '\u{73d}'),
    ('\u{73f}', '\u{741}'),
    ('\u{743}', '\u{743}'),
    ('\u{745}', '\u{745}'),
    ('\u{747}', '\u{747}'),
    ('\u{749}', '\u{74a}'),
    ('\u{7eb}', '\u{7f1}'),
    ('\u{7f3}', '\u{7f3}'),
    ('\u{816}', '\u{819}'),
    ('\u{81b}', '\u{823}'),
    ('\u{825}', '\u{827}'),
    ('\u{829}', '\u{82d}'),
    ('\u{951}', '\u{951}'),
    ('\u{953}', '\u{954}'),
    ('\u{f82}', '\u{f83}'),
    ('\u{f86}', '\u{f87}'),
    ('\u{135d}', '\u{135f}'),
    ('\u{17dd}', '\u{17dd}'),
    ('\u{193a}', '\u{193a}'),
    ('\u{1a17}', '\u{1a17}'),
    ('\u{1a75}', '\u{1a7c}'),
    ('\u{1b6b}', '\u{1b6b}'),
    ('\u{1b6d}', '\u{1b73}'),
    ('\u{1cd0}', '\u{1cd2}'),
    ('\u{1cda}', '\u{1cdb}'),
    ('\u{1ce0}', '\u{1ce0}'),
    ('\u{1dc0}', '\u{1dc1}'),
    ('\u{1dc3}', '\u{1dc9}'),
    ('\u{1dcb}', '\u{1dcc}'),
    ('\u{1dd1}', '\u{1de6}'),
    ('\u{1dfe}', '\u{1dfe}'),
    ('\u{20d0}', '\u{20d1}'),
    ('\u{20d4}', '\u{20d7}'),
    ('\u{20db}', '\u{20dc}'),
    ('\u{20e1}', '\u{20e1}'),
    ('\u{20e7}', '\u{20e7}'),
    ('\u{20e9}', '\u{20e9}'),
    ('\u{20f0}', '\u{20f0}'),
    ('\u{2cef}', '\u{2cf1}'),
    ('\u{2de0}', '\u{2dff}'),
    ('\u{a66f}', '\u{a66f}'),
    ('\u{a67c}', '\u{a67d}'),
    ('\u{a6f0}', '\u{a6f1}'),
    ('\u{a8e0}', '\u{a8f1}'),
    ('\u{aab0}', '\u{aab0}'),
    ('\u{aab2}', '\u{aab3}'),
    ('\u{aab7}', '\u{aab8}'),
    ('\u{aabe}', '\u{aabf}'),
    ('\u{aac1}', '\u{aac1}'),
    ('\u{fe20}', '\u{fe26}'),
    ('\u{10a0f}', '\u{10a0f}'),
    ('\u{10a38}', '\u{10a38}'),
    ('\u{1d185}', '\u{1d189}'),
    ('\u{1d1aa}', '\u{1d1ad}'),
    ('\u{1d242}', '\u{1d244}'),
];

#[cfg(test)]
mod tests {
    use image::DynamicImage;
    use ratatui::layout::Size;
    use ratatui_image::picker::{Picker, ProtocolType};

    use super::*;

    fn picture(cols: u16, rows: u16) -> SlicedProtocol {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Kitty);
        let image = DynamicImage::new_rgba8(u32::from(cols) * 10, u32::from(rows) * 20);
        SlicedProtocol::new(&picker, image, Some(Size::new(cols, rows))).expect("a picture")
    }

    fn marks(symbol: &str) -> Vec<char> {
        symbol
            .chars()
            .skip_while(|c| *c != PLACEHOLDER)
            .skip(1)
            .collect()
    }

    #[test]
    fn covering_a_cell_leaves_the_rest_of_the_row() {
        let screen = Rect::new(0, 0, 20, 10);
        let mut buf = Buffer::empty(screen);
        let mut placeholders = Placeholders::default();
        // From its third row down.
        placeholders.draw(&picture(8, 6), Rect::new(4, 1, 16, 4), 2, &mut buf);
        buf.set_string(6, 2, "ab", ratatui::style::Style::new());
        placeholders.finish(&mut buf);

        assert_eq!(buf[(6, 2)].symbol(), "a");
        assert_eq!(buf[(6, 2)].diff_option, CellDiffOption::None);
        let next = marks(buf[(8, 2)].symbol());
        let place = [diacritic(3), diacritic(4)].map(|mark| mark.expect("a mark"));
        assert_eq!(next[..2], place);
        assert_eq!(marks(buf[(9, 2)].symbol()).len(), 0, "counts on from there");
        assert_eq!(marks(buf[(8, 1)].symbol()).len(), 0, "nothing covered here");
    }

    #[test]
    fn a_picture_arrives_even_if_its_corner_is_covered() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 10));
        let mut placeholders = Placeholders::default();
        let picture = picture(8, 6);
        let area = Rect::new(4, 1, 8, 6);
        placeholders.draw(&picture, area, 0, &mut buf);
        buf.set_string(4, 1, "popup", ratatui::style::Style::new());
        placeholders.finish(&mut buf);
        assert!(buf[(0, 0)].symbol().starts_with("\x1b_G"));
        assert!(buf[(0, 0)].symbol().ends_with(' '));
        assert_eq!(buf[(4, 1)].symbol(), "p");

        // Only once.
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 10));
        placeholders.draw(&picture, area, 0, &mut buf);
        placeholders.finish(&mut buf);
        assert_eq!(buf[(0, 0)].symbol(), " ");
        assert_eq!(marks(buf[(4, 1)].symbol()).len(), 3);
    }

    #[test]
    fn marks_match_the_ones_the_library_uses() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 1, 297));
        let mut placeholders = Placeholders::default();
        placeholders.draw(&picture(1, 297), buf.area, 0, &mut buf);
        for row in 0..297 {
            assert_eq!(
                marks(buf[(0, row)].symbol()).first().copied(),
                diacritic(row)
            );
        }
        assert_eq!(diacritic(297), None);
    }
}
