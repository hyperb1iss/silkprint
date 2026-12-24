#![doc = include_str!("../README.md")]
#![no_std]

/// The whole of `NotoColorEmoji.ttf`.
pub static NOTO_COLOR_EMOJI: &[u8] = include_bytes!("../noto-emoji/NotoColorEmoji.ttf");
