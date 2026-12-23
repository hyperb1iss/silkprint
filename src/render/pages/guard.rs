//! Limits on what an untrusted PDF may ask for.
//!
//! Hayro decodes images and streams without a memory ceiling and offers no way
//! to cancel, so anything that can be judged from a header is judged here,
//! before a page is rasterized.

use std::time::Duration;

use hayro::hayro_syntax::Filter;
use hayro::hayro_syntax::object::dict::keys;
use hayro::hayro_syntax::object::{Dict, Object, Stream};
use hayro_jbig2::{DecodeSettings, Page};

/// Longest a document may take to open.
pub(super) const OPEN_LIMIT: Duration = Duration::from_secs(30);
/// Longest a single page job may run before its worker is written off.
pub(super) const PAGE_LIMIT: Duration = Duration::from_secs(20);
/// Longest a page scan may run before it stops where it is and keeps what it has.
pub(super) const SCAN_LIMIT: Duration = Duration::from_secs(8);

/// Raster ceilings; larger requests are scaled down to fit.
pub(super) const MAX_RASTER_SIDE: f32 = 16_384.0;
pub(super) const MAX_RASTER_AREA: f32 = 64.0 * 1024.0 * 1024.0;

/// Glyphs kept per page. The densest real pages hold around 20,000.
pub(super) const MAX_GLYPHS: usize = 200_000;
/// Copies of a tiling pattern drawn to build a single tile.
pub(super) const MAX_TILE_COPIES: f64 = 10_000.0;

/// Outline entries, links per page and named destinations kept.
pub(super) const MAX_OUTLINE: usize = 20_000;
pub(super) const MAX_LINKS: usize = 5_000;
pub(super) const MAX_DESTINATIONS: usize = 200_000;
/// Deepest outline or name-tree nesting followed.
pub(super) const MAX_DEPTH: u8 = 32;

/// Pixels in a single image. An A0 sheet scanned at 300 dpi is 140 million.
const MAX_IMAGE_PIXELS: u64 = 160_000_000;
/// Estimated working memory for decoding a single JPEG 2000 image.
const MAX_JPX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Why a page will not be rasterized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refusal(pub String);

/// Checks an image, and the masks that come with it, before anything decodes
/// them.
///
/// The claimed size is read the way hayro reads it. Several codecs take their
/// size from elsewhere, so for them the claim says nothing. JPEG needs no check
/// of its own: hayro shrinks its header to the claim.
pub(super) fn vet_image(image: &Stream<'_>) -> Result<(), Refusal> {
    vet_stream(image)?;
    [keys::SMASK, keys::MASK]
        .into_iter()
        .filter_map(|key| image.dict().get::<Stream<'_>>(key))
        .try_for_each(|mask| vet_stream(&mask))
}

fn vet_stream(stream: &Stream<'_>) -> Result<(), Refusal> {
    let dict = stream.dict();
    let side = |short: &[u8], long: &[u8]| {
        let side = dict.get::<u32>(short).or_else(|| dict.get::<u32>(long));
        u64::from(side.unwrap_or(0))
    };
    let height = side(keys::H, keys::HEIGHT);
    vet_size(side(keys::W, keys::WIDTH), height)?;

    for (position, filter) in stream.filters().iter().enumerate() {
        match filter {
            Filter::CcittFaxDecode => vet_size(fax_columns(dict), height)?,
            // Another filter in front hides the header, and no known producer
            // does it.
            Filter::Jbig2Decode if position > 0 => {
                return Err(Refusal("a wrapped JBIG2 image".to_owned()));
            }
            Filter::JpxDecode if position > 0 => {
                return Err(Refusal("a wrapped JPEG 2000 image".to_owned()));
            }
            Filter::Jbig2Decode => {
                let (data, settings) = (stream.raw_data(), DecodeSettings::default());
                // One that cannot be read will not be decoded either.
                if let Ok(page) = Page::new_embedded(&data, None, &settings) {
                    vet_size(page.width().into(), page.height().into())?;
                }
            }
            Filter::JpxDecode => {
                let cost = jpx::working_memory(&stream.raw_data());
                if cost > MAX_JPX_BYTES {
                    return Err(Refusal(
                        "a JPEG 2000 image that needs too much memory to decode".to_owned(),
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn vet_size(width: u64, height: u64) -> Result<(), Refusal> {
    if width.saturating_mul(height) > MAX_IMAGE_PIXELS {
        return Err(Refusal(format!("a {width}x{height} image")));
    }
    Ok(())
}

/// The widest row any fax parameters of a stream ask for.
fn fax_columns(dict: &Dict<'_>) -> u64 {
    const DEFAULT: u64 = 1728;
    [keys::DP, keys::DECODE_PARMS]
        .into_iter()
        .filter_map(|key| dict.get::<Object<'_>>(key))
        .flat_map(|params| match params {
            Object::Array(list) => list.filter_iter::<Dict<'_>>().collect(),
            single => Vec::from_iter(single.into_dict()),
        })
        .filter_map(|params| params.get::<usize>(keys::COLUMNS))
        .map(|columns| u64::try_from(columns).unwrap_or(u64::MAX))
        .fold(DEFAULT, u64::max)
}

/// Prices a JPEG 2000 image without decoding it.
///
/// A header of under a hundred bytes can declare billions of samples, or carve
/// a modest image into one-sample tiles or precincts that each cost a struct.
/// Following the markers would only work as long as this parser and the
/// decoder's agree on every malformed file. So nothing is followed: whatever
/// reads as a size or a coding style counts, wherever it is, and the dearest
/// wins. In image data either is one chance in trillions.
mod jpx {
    const START_AND_SIZE: [u8; 4] = [0xFF, 0x4F, 0xFF, 0x51];
    const COD: u8 = 0x52;
    const COC: u8 = 0x53;

    /// Rough decoder overhead per sample, code block and tile component.
    const SAMPLE_BYTES: u64 = 12;
    const BLOCK_BYTES: u64 = 200;
    const LAYER_BYTES: u64 = 40;
    const TILE_COMPONENT_BYTES: u64 = 256;

    pub fn working_memory(data: &[u8]) -> u64 {
        let style = Style::finest(data);
        data.windows(START_AND_SIZE.len())
            .enumerate()
            .filter(|(_, window)| *window == START_AND_SIZE)
            .filter_map(|(at, _)| Size::read(data.get(at + 6..)?))
            .map(|size| size.price(&style))
            .max()
            .unwrap_or(0)
    }

    struct Size {
        samples: u64,
        tiles: u64,
        components: u64,
    }

    impl Size {
        /// Reads a SIZ segment, starting after its length.
        fn read(data: &[u8]) -> Option<Self> {
            let field = |index: usize| long(data, 2 + index * 4).map(u64::from);
            let components = u64::from(word(data, 34)?).max(1);
            // Tiles start at an origin of their own, so they can outnumber the
            // pixels.
            let tiles =
                |end: u64, origin: u64, size: u64| end.saturating_sub(origin).div_ceil(size.max(1));
            let width = field(0)?.saturating_sub(field(2)?);
            let height = field(1)?.saturating_sub(field(3)?);
            Some(Self {
                samples: width.saturating_mul(height).saturating_mul(components),
                tiles: tiles(field(0)?, field(6)?, field(4)?).saturating_mul(tiles(
                    field(1)?,
                    field(7)?,
                    field(5)?,
                )),
                components,
            })
        }

        fn price(&self, style: &Style) -> u64 {
            let blocks = self.samples / style.block_area;
            let block = BLOCK_BYTES + LAYER_BYTES * u64::from(style.layers);
            self.samples
                .saturating_mul(SAMPLE_BYTES)
                .saturating_add(blocks.saturating_mul(block))
                .saturating_add(
                    self.tiles
                        .saturating_mul(self.components)
                        .saturating_mul(TILE_COMPONENT_BYTES),
                )
        }
    }

    /// The finest subdivision any coding style in the stream asks for.
    struct Style {
        block_area: u64,
        layers: u16,
    }

    impl Style {
        fn finest(data: &[u8]) -> Self {
            let mut style = Self {
                block_area: 1 << 12,
                layers: 1,
            };
            for (at, window) in data.windows(2).enumerate() {
                // The declared length is skipped: the decoder ignores it.
                let body = data.get(at + 4..).unwrap_or_default();
                match window {
                    [0xFF, COD] => style.read_default(body),
                    // The component index takes two bytes in images with more
                    // than 256 of them.
                    [0xFF, COC] => {
                        style.read_blocks(body.get(1..).unwrap_or_default());
                        style.read_blocks(body.get(2..).unwrap_or_default());
                    }
                    _ => {}
                }
            }
            style
        }

        fn read_default(&mut self, body: &[u8]) {
            let [flags, 0..=4, 0, layers @ 1..=32, _, rest @ ..] = body else {
                return;
            };
            if self.read_parameters(*flags, rest) {
                self.layers = self.layers.max(u16::from(*layers));
            }
        }

        /// `body` starts at the flags of a component's style.
        fn read_blocks(&mut self, body: &[u8]) {
            if let [flags, rest @ ..] = body {
                self.read_parameters(*flags, rest);
            }
        }

        /// `body` starts at the number of decomposition levels. Returns false
        /// if the decoder would reject it.
        fn read_parameters(&mut self, flags: u8, body: &[u8]) -> bool {
            let [
                levels @ 0..=32,
                width @ 0..=8,
                height @ 0..=8,
                _,
                0 | 1,
                precincts @ ..,
            ] = body
            else {
                return false;
            };
            let mut exponent = u32::from(width + height) + 4;
            if flags & 1 == 1 {
                for precinct in precincts.iter().take(usize::from(*levels) + 1) {
                    exponent = exponent.min(u32::from(precinct & 0xF) + u32::from(precinct >> 4));
                }
            }
            self.block_area = self.block_area.min(1 << exponent);
            true
        }
    }

    fn word(data: &[u8], at: usize) -> Option<u16> {
        let bytes = data.get(at..at.checked_add(2)?)?;
        Some(u16::from_be_bytes(bytes.try_into().ok()?))
    }

    fn long(data: &[u8], at: usize) -> Option<u32> {
        let bytes = data.get(at..at.checked_add(4)?)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?))
    }

    #[cfg(test)]
    mod tests {
        use super::working_memory;

        fn codestream(size: u32, tile: u32, components: u16, precinct: Option<u8>) -> Vec<u8> {
            let mut out = vec![0xFF, 0x4F, 0xFF, 0x51];
            out.extend((38 + 3 * components).to_be_bytes());
            out.extend(0u16.to_be_bytes());
            for value in [size, size, 0, 0, tile, tile, 0, 0] {
                out.extend(value.to_be_bytes());
            }
            out.extend(components.to_be_bytes());
            for _ in 0..components {
                out.extend([7, 1, 1]);
            }
            let precincts = precinct.map_or(vec![], |value| vec![value; 6]);
            out.extend([0xFF, 0x52]);
            out.extend(
                u16::try_from(12 + precincts.len())
                    .unwrap_or(0)
                    .to_be_bytes(),
            );
            out.push(u8::from(precinct.is_some()));
            out.extend([0, 0, 1, 0, 5, 4, 4, 0, 0]);
            out.extend(precincts);
            out.extend([0xFF, 0xD9]);
            out
        }

        #[test]
        fn an_ordinary_scan_is_cheap() {
            let page = codestream(5_000, 1_024, 3, None);
            assert!(working_memory(&page) < 1_500_000_000);
        }

        #[test]
        fn a_tiny_header_declaring_a_huge_image_is_priced_as_one() {
            let bomb = codestream(90_000, 90_000, 1, None);
            assert!(bomb.len() < 100, "bomb is {} bytes", bomb.len());
            assert!(working_memory(&bomb) > 90_000_000_000);
        }

        #[test]
        fn sample_sized_tiles_and_precincts_are_priced() {
            let plain = working_memory(&codestream(3_000, 3_000, 1, None));
            assert!(working_memory(&codestream(3_000, 1, 1, None)) > plain * 10);
            assert!(working_memory(&codestream(3_000, 3_000, 1, Some(0))) > plain * 10);
        }

        #[test]
        fn decoys_and_broken_tails_do_not_hide_the_real_size() {
            let real = codestream(90_000, 90_000, 1, None);
            let mut data = codestream(8, 8, 1, None).repeat(100);
            data.extend(&real);
            assert!(working_memory(&data) > 90_000_000_000);

            let mut data = real;
            data.truncate(data.len() - 1);
            data.push(0);
            assert!(working_memory(&data) > 90_000_000_000);
        }

        #[test]
        fn tiles_outside_the_image_are_priced() {
            // An 8 by 8 image at the far corner of a grid of one-pixel tiles.
            let mut data = codestream(60_000, 1, 1, None);
            for offset in [16, 20] {
                data[offset..offset + 4].copy_from_slice(&59_992_u32.to_be_bytes());
            }
            assert!(working_memory(&data) > 90_000_000_000);
        }

        #[test]
        fn a_style_behind_a_false_length_is_priced() {
            let mut data = codestream(3_000, 3_000, 1, None);
            let end = data.len() - 2;
            let fine = codestream(8, 8, 1, Some(0));
            let style = fine.len() - 22;
            // The length of the first style claims the second one.
            let first = end - 14;
            data[first + 2..first + 4].copy_from_slice(&500_u16.to_be_bytes());
            data.splice(end..end, fine[style..].iter().copied());
            let plain = working_memory(&codestream(3_000, 3_000, 1, None));
            assert!(working_memory(&data) > plain * 10);
        }

        #[test]
        fn truncated_headers_do_not_panic() {
            let full = codestream(500, 500, 3, Some(0x88));
            for end in 0..full.len() {
                working_memory(&full[..end]);
            }
        }
    }
}
