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

/// Checks an image before anything decodes it.
///
/// `width` and `height` are what the image dictionary claims. Several codecs
/// take their size from elsewhere, so the claim alone says nothing about them.
/// JPEG needs no check of its own: hayro shrinks its header to the claim.
pub(super) fn vet_image(width: u32, height: u32, stream: &Stream<'_>) -> Result<(), Refusal> {
    vet_size(width.into(), height.into())?;
    let filters = stream.filters();
    for (position, filter) in filters.iter().enumerate() {
        match filter {
            Filter::CcittFaxDecode => vet_size(fax_columns(stream.dict()), height.into())?,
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
                    return Err(Refusal(format!(
                        "a JPEG 2000 image that needs about {} GB to decode",
                        cost / 1_000_000_000
                    )));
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
            Object::Array(list) => list.iter::<Object<'_>>().collect(),
            single => vec![single],
        })
        .filter_map(Object::into_dict)
        .filter_map(|params| params.get::<usize>(keys::COLUMNS))
        .map(|columns| u64::try_from(columns).unwrap_or(u64::MAX))
        .fold(DEFAULT, u64::max)
}

/// Reads just enough of a JPEG 2000 codestream to price it.
///
/// A header of under a hundred bytes can declare billions of samples, or carve
/// a modest image into one-sample tiles or precincts that each cost a struct.
mod jpx {
    const START_AND_SIZE: [u8; 4] = [0xFF, 0x4F, 0xFF, 0x51];
    const COD: u8 = 0x52;
    const COC: u8 = 0x53;
    const TILE_PART: u8 = 0x90;
    const DATA: u8 = 0x93;
    const END: u8 = 0xD9;

    /// Rough decoder overhead per sample, code block and tile component.
    const SAMPLE_BYTES: u64 = 12;
    const BLOCK_BYTES: u64 = 200;
    const LAYER_BYTES: u64 = 40;
    const TILE_COMPONENT_BYTES: u64 = 256;

    pub fn working_memory(data: &[u8]) -> u64 {
        // A container could hold decoy codestreams; the dearest one counts.
        data.windows(START_AND_SIZE.len())
            .enumerate()
            .filter(|(_, window)| *window == START_AND_SIZE)
            .take(64)
            .filter_map(|(at, _)| data.get(at + 2..))
            .filter_map(price)
            .max()
            .unwrap_or(0)
    }

    fn price(data: &[u8]) -> Option<u64> {
        let size = Size::read(data.get(4..)?)?;
        let area = size.width.checked_mul(size.height)?;
        let samples = area.saturating_mul(size.components);

        let mut style = Style {
            block_area: u64::MAX,
            layers: 1,
        };
        let mut at = 2 + usize::from(word(data, 2)?);
        while let Some([0xFF, marker]) = data.get(at..at + 2) {
            match *marker {
                COD => style.read_default(data.get(at + 4..)?),
                COC => style.read_component(data.get(at + 4..)?, size.components),
                END => break,
                _ => {}
            }
            // Tile data is skipped by the length its header declares.
            if *marker == TILE_PART {
                let length = usize::try_from(long(data, at + 6)?).ok()?;
                let header = tile_header(data, at + 12, &mut style, size.components);
                at = if length == 0 { header } else { at + length };
                continue;
            }
            at += 2 + usize::from(word(data, at + 2)?);
        }

        let blocks = samples / style.block_area.max(1);
        let tiles = size
            .width
            .div_ceil(size.tile_width)
            .saturating_mul(size.height.div_ceil(size.tile_height));
        Some(
            samples
                .saturating_mul(SAMPLE_BYTES)
                .saturating_add(
                    blocks.saturating_mul(BLOCK_BYTES + LAYER_BYTES * u64::from(style.layers)),
                )
                .saturating_add(
                    tiles
                        .saturating_mul(size.components)
                        .saturating_mul(TILE_COMPONENT_BYTES),
                ),
        )
    }

    fn tile_header(data: &[u8], mut at: usize, style: &mut Style, components: u64) -> usize {
        while let Some([0xFF, marker]) = data.get(at..at + 2) {
            let body = data.get(at + 4..).unwrap_or_default();
            match *marker {
                COD => style.read_default(body),
                COC => style.read_component(body, components),
                DATA | END => return data.len(),
                _ => {}
            }
            let Some(length) = word(data, at + 2) else {
                break;
            };
            at += 2 + usize::from(length);
        }
        data.len()
    }

    struct Size {
        width: u64,
        height: u64,
        tile_width: u64,
        tile_height: u64,
        components: u64,
    }

    impl Size {
        /// Reads a SIZ segment, starting after its length and capability words.
        fn read(data: &[u8]) -> Option<Self> {
            let field = |index: usize| long(data, 2 + index * 4).map(u64::from);
            Some(Self {
                width: field(0)?.saturating_sub(field(2)?),
                height: field(1)?.saturating_sub(field(3)?),
                tile_width: field(4)?.max(1),
                tile_height: field(5)?.max(1),
                components: u64::from(word(data, 34)?).max(1),
            })
        }
    }

    /// The finest subdivision any coding style in the stream asks for.
    struct Style {
        block_area: u64,
        layers: u16,
    }

    impl Style {
        fn read_default(&mut self, body: &[u8]) {
            let (Some(flags), Some(layers)) = (body.first(), word(body, 2)) else {
                return;
            };
            self.layers = self.layers.max(layers.min(32));
            self.read_blocks(flags & 1 == 1, body.get(5..).unwrap_or_default());
        }

        fn read_component(&mut self, body: &[u8], components: u64) {
            let index_bytes = if components < 257 { 1 } else { 2 };
            let Some(flags) = body.get(index_bytes) else {
                return;
            };
            self.read_blocks(
                flags & 1 == 1,
                body.get(index_bytes + 1..).unwrap_or_default(),
            );
        }

        /// `body` starts at the number of decomposition levels.
        fn read_blocks(&mut self, has_precincts: bool, body: &[u8]) {
            let [levels, width, height, _, _, precincts @ ..] = body else {
                return;
            };
            let exponent = u32::from(width & 0xF) + u32::from(height & 0xF) + 4;
            self.block_area = self.block_area.min(1 << exponent);
            if has_precincts {
                for precinct in precincts.iter().take(usize::from(*levels) + 1) {
                    let exponent = u32::from(precinct & 0xF) + u32::from(precinct >> 4);
                    self.block_area = self.block_area.min(1 << exponent);
                }
            }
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
        fn a_decoy_codestream_does_not_hide_the_real_one() {
            let mut data = codestream(8, 8, 1, None);
            data.extend(codestream(90_000, 90_000, 1, None));
            assert!(working_memory(&data) > 90_000_000_000);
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
