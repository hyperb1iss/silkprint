//! Pictures on their way to the terminal.
//!
//! For kitty's protocol, `ratatui-image` sends every pixel as it is. A screen
//! full of a PDF on a 4K display is 45 MB that way, and takes the terminal half
//! a second to swallow. The same pages are well under 1 MB as PNG, which every
//! terminal with this protocol reads.

use std::fmt::Write as _;
use std::hash::{BuildHasher as _, RandomState};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use base64::Engine as _;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageEncoder as _, RgbaImage};
use ratatui::layout::Size;
use ratatui::style::Color;
use ratatui_image::Resize;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::SlicedProtocol;

/// A picture in the form the terminal takes.
pub(super) enum Picture {
    Kitty(KittyPicture),
    Other(SlicedProtocol),
}

impl Picture {
    /// `canvas` is opaque and covers exactly `size` cells.
    pub(super) fn new(picker: &Picker, canvas: RgbaImage, size: Size) -> Option<Self> {
        if picker.protocol_type() == ProtocolType::Kitty {
            return KittyPicture::new(canvas, size, picker.tmux_detected()).map(Self::Kitty);
        }
        SlicedProtocol::new_with_resize(picker, canvas.into(), size, Resize::Fit(None))
            .ok()
            .map(Self::Other)
    }

    pub(super) fn size(&self) -> Size {
        match self {
            Self::Kitty(picture) => picture.size,
            Self::Other(picture) => picture.size(),
        }
    }
}

pub(super) struct KittyPicture {
    number: u32,
    size: Size,
    upload: String,
    sent: AtomicBool,
}

impl KittyPicture {
    fn new(canvas: RgbaImage, size: Size, in_tmux: bool) -> Option<Self> {
        let (width, height) = canvas.dimensions();
        let pixels = DynamicImage::from(canvas).into_rgb8();
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Up)
            .write_image(&pixels, width, height, ExtendedColorType::Rgb8)
            .ok()?;
        let number = next_number();
        Some(Self {
            number,
            size,
            upload: upload(&png, number, size, in_tmux),
            sent: AtomicBool::new(false),
        })
    }

    /// What the terminal has to be told before it can show the picture. Only
    /// the first call gets an answer.
    pub(super) fn upload(&self) -> Option<&str> {
        (!self.sent.swap(true, Ordering::Relaxed)).then_some(self.upload.as_str())
    }

    /// Placeholders name their picture by their color, plus eight more bits
    /// that are written as a mark.
    pub(super) fn color(&self) -> Color {
        let [_, r, g, b] = self.number.to_be_bytes();
        Color::Rgb(r, g, b)
    }

    pub(super) fn high_bits(&self) -> u16 {
        u16::from(self.number.to_be_bytes()[0])
    }
}

/// Numbers are shared by all programs in the terminal, so they start anywhere.
fn next_number() -> u32 {
    static START: OnceLock<u32> = OnceLock::new();
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let start = START.get_or_init(|| {
        let [a, b, c, d, ..] = RandomState::new().hash_one(0_u8).to_be_bytes();
        u32::from_be_bytes([a, b, c, d])
    });
    start
        .wrapping_add(COUNT.fetch_add(1, Ordering::Relaxed))
        .max(1)
}

fn upload(png: &[u8], number: u32, size: Size, in_tmux: bool) -> String {
    /// Bytes that make up the 4096 characters allowed in one message.
    const CHUNK: usize = 4096 / 4 * 3;
    let (start, escape, end) = if in_tmux {
        ("\x1bPtmux;", "\x1b\x1b", "\x1b\\")
    } else {
        ("", "\x1b", "")
    };
    let chunks = png.chunks(CHUNK);
    let mut left = chunks.len();
    let mut out = String::with_capacity(left * (4096 + 32) + 64);
    for (index, chunk) in chunks.enumerate() {
        left -= 1;
        let more = u8::from(left > 0);
        let _ = write!(out, "{start}{escape}_Gq=2,");
        if index == 0 {
            let Size { width, height } = size;
            let _ = write!(out, "i={number},a=T,U=1,f=100,t=d,c={width},r={height},");
        }
        let _ = write!(out, "m={more};");
        base64::engine::general_purpose::STANDARD.encode_string(chunk, &mut out);
        let _ = write!(out, "{escape}\\{end}");
    }
    out
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    /// The messages in `upload`, as their settings and data.
    fn messages(upload: &str) -> Vec<(&str, &str)> {
        upload
            .split("\x1b_G")
            .skip(1)
            .map(|message| {
                let message = message.strip_suffix("\x1b\\").expect("closed");
                message.split_once(';').expect("data")
            })
            .collect()
    }

    #[test]
    fn the_terminal_gets_the_picture_as_a_png() {
        let size = Size::new(30, 10);
        // Noise, so that it takes more than one message.
        let canvas = RgbaImage::from_fn(300, 200, |x, y| {
            let [r, g, b, _] = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(97)).to_be_bytes();
            Rgba([r, g, b, 255])
        });
        let picture = KittyPicture::new(canvas.clone(), size, false).expect("encoded");
        let upload = picture.upload().expect("first time");
        assert_eq!(picture.upload(), None, "sent once");

        let messages = messages(upload);
        let number = picture.number;
        assert_eq!(
            messages[0].0,
            format!("q=2,i={number},a=T,U=1,f=100,t=d,c=30,r=10,m=1")
        );
        let (last, rest) = messages.split_last().expect("messages");
        assert_eq!(last.0, "q=2,m=0");
        assert!(rest[1..].iter().all(|(settings, _)| *settings == "q=2,m=1"));
        assert!(messages.iter().all(|(_, data)| data.len() <= 4096));

        let png: Vec<u8> = messages
            .iter()
            .flat_map(|(_, data)| {
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .expect("base64")
            })
            .collect();
        let back = image::load_from_memory(&png).expect("a png").into_rgba8();
        let is_same = back == canvas;
        assert!(is_same, "the pixels changed");
    }

    #[test]
    fn tmux_passes_every_message_on() {
        let picture = KittyPicture::new(RgbaImage::new(10, 20), Size::new(1, 1), true);
        let picture = picture.expect("encoded");
        let upload = picture.upload().expect("first time");
        assert!(upload.starts_with("\x1bPtmux;\x1b\x1b_G"), "{upload:?}");
        assert!(upload.ends_with("\x1b\x1b\\\x1b\\"), "{upload:?}");
    }

    #[test]
    fn color_and_high_bits_spell_the_number() {
        let picture = |number| KittyPicture {
            number,
            size: Size::new(1, 1),
            upload: String::new(),
            sent: AtomicBool::new(false),
        };
        assert_eq!(picture(0x0102_0304).color(), Color::Rgb(2, 3, 4));
        assert_eq!(picture(0x0102_0304).high_bits(), 1);
        assert_ne!(next_number(), next_number());
    }
}
