use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};

use comrak::nodes::{AstNode, NodeValue};
use typst::visualize::{ExchangeFormat, ImageFormat, RasterFormat, VectorFormat};

use crate::warnings::{SilkprintWarning, WarningCollector};

use super::assets::Assets;
use super::paths::{NO_SUCH_FILE, resolve_in_project};
use super::remote::percent_decode;
use super::semantics::is_http_url;
use super::typst::{Fonts, check_snippet};

/// Virtual path prefix for image bytes served through the Typst world.
pub const IMAGE_VPATH_PREFIX: &str = "/__image_";

/// How large a document wants a picture to be, in pixels of a web page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PictureSize {
    #[default]
    Natural,
    Width(u16),
    Height(u16),
    /// Percent of the width there is.
    Share(u16),
}

impl PictureSize {
    /// The size given by the attributes of an `<img>`. The proportions of a
    /// picture are its own, so of two numbers only the width counts.
    pub(crate) fn declared(width: Option<&str>, height: Option<&str>) -> Self {
        /// Only ever a plain number: this ends up in Typst source.
        fn number(text: &str) -> Option<u16> {
            let value = text.trim().parse::<f64>().ok()?;
            let limit = f64::from(u16::MAX);
            (value.is_finite() && value > 0.0)
                .then(|| format!("{:.0}", value.clamp(1.0, limit)).parse().ok())
                .flatten()
        }
        let pixels = |raw: &str| number(raw.trim().trim_end_matches("px"));
        if let Some(percent) = width.and_then(|raw| raw.trim().strip_suffix('%')) {
            return number(percent).map_or(Self::Natural, Self::Share);
        }
        width
            .and_then(pixels)
            .map(Self::Width)
            .or_else(|| height.and_then(pixels).map(Self::Height))
            .unwrap_or_default()
    }

    /// Whether it asks for more room than a badge would.
    #[cfg(feature = "terminal")]
    pub(crate) fn is_large(self) -> bool {
        match self {
            Self::Natural => false,
            Self::Width(px) => px >= 64,
            Self::Height(px) => px >= 48,
            Self::Share(_) => true,
        }
    }

    /// Whether it asks for no more room than an icon in a line of text.
    #[cfg(feature = "terminal")]
    pub(crate) fn is_tiny(self) -> bool {
        self != Self::Natural && !self.is_large()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMode {
    Compile,
    TypstOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparedImage {
    Available { typst_path: String },
    Missing,
    Skipped,
}

/// Every image a document refers to, resolved before Typst sees it.
///
/// Typst can only reach the bytes collected here, and it aborts the whole
/// document when one image is missing or corrupt. So compiled images are read
/// and tried first, then handed over as virtual files. Anything unusable
/// becomes a warning and a placeholder.
#[derive(Debug, Default)]
pub struct PreparedImages {
    images: HashMap<String, PreparedImage>,
    embedded: HashMap<String, Vec<u8>>,
}

/// Where a document's images come from.
#[derive(Clone, Copy)]
pub struct ImageSources<'a> {
    pub mode: ImageMode,
    /// Directory that relative paths resolve against, and whose project limits
    /// how far a path may reach.
    pub root_dir: Option<&'a Path>,
    pub assets: &'a Assets,
    pub fonts: &'a Fonts,
}

impl PreparedImages {
    pub fn prepare<'a>(
        root: &'a AstNode<'a>,
        sources: ImageSources<'_>,
        warnings: &mut WarningCollector,
    ) -> Self {
        let mut found: Vec<String> = Vec::new();
        for node in root.descendants() {
            let data = node.data.borrow();
            match &data.value {
                NodeValue::Image(link) => found.push(link.url.clone()),
                NodeValue::HtmlBlock(block) => {
                    found.extend(super::html::collect_image_sources(&block.literal));
                }
                NodeValue::HtmlInline(html) if html.to_ascii_lowercase().contains("<img") => {
                    found.extend(super::html::collect_image_sources(html));
                }
                _ => {}
            }
        }
        let mut known = HashSet::new();
        found.retain(|src| known.insert(src.clone()));

        let mut fetched = match sources.mode {
            ImageMode::Compile => fetch_all(&found),
            ImageMode::TypstOnly => HashMap::new(),
        };
        let mut prepared = Self::default();
        for src in found {
            let image = match fetched.remove(&src) {
                Some(Ok(bytes)) => prepared.embed(&src, bytes, sources, warnings),
                Some(Err(message)) => {
                    warnings.push(SilkprintWarning::RemoteImageFetchFailed {
                        url: src.clone(),
                        message,
                    });
                    PreparedImage::Skipped
                }
                None if is_remote_image(&src) => {
                    warnings.push(SilkprintWarning::RemoteImageSkipped { url: src.clone() });
                    PreparedImage::Skipped
                }
                None => prepared.prepare_local(&src, sources, warnings),
            };
            prepared.images.insert(src, image);
        }
        prepared
    }

    pub fn resolve(&self, src: &str) -> Option<&PreparedImage> {
        self.images.get(src)
    }

    /// Path Typst can load `src` from, if it turned out to be usable.
    pub(crate) fn typst_path(&self, src: &str) -> Option<&str> {
        match self.resolve(src) {
            Some(PreparedImage::Available { typst_path }) => Some(typst_path),
            _ => None,
        }
    }

    /// Image bytes keyed by the virtual path Typst loads them from.
    pub fn embedded(&self) -> &HashMap<String, Vec<u8>> {
        &self.embedded
    }

    /// Images that load from the path the document gives, as in dumped source.
    #[cfg(test)]
    pub(crate) fn as_written(sources: &[&str]) -> Self {
        let available = |src: &&str| {
            let typst_path = (*src).to_string();
            (typst_path.clone(), PreparedImage::Available { typst_path })
        };
        Self {
            images: sources.iter().map(available).collect(),
            embedded: HashMap::new(),
        }
    }

    fn prepare_local(
        &mut self,
        src: &str,
        sources: ImageSources<'_>,
        warnings: &mut WarningCollector,
    ) -> PreparedImage {
        let bytes = match sources.assets.get(src) {
            Some(bytes) => Ok(bytes.to_vec()),
            None => read_local(src, sources.root_dir),
        };
        match bytes {
            Ok(bytes) => match sources.mode {
                ImageMode::Compile => self.embed(src, bytes, sources, warnings),
                // Dumped source keeps the author's own path.
                ImageMode::TypstOnly => PreparedImage::Available {
                    typst_path: src.to_string(),
                },
            },
            Err(warning) => {
                warnings.push(warning);
                PreparedImage::Missing
            }
        }
    }

    /// Register an image under a virtual path, if Typst can draw it.
    fn embed(
        &mut self,
        src: &str,
        bytes: Vec<u8>,
        sources: ImageSources<'_>,
        warnings: &mut WarningCollector,
    ) -> PreparedImage {
        let checked = typst_readable(src, bytes)
            .ok_or_else(|| "unsupported image format".to_string())
            .and_then(|(bytes, ext)| {
                let path = format!("{IMAGE_VPATH_PREFIX}{}.{ext}", self.embedded.len());
                let markup = format!("#image(\"{path}\")");
                check_snippet(&markup, sources.fonts, Some((&path, &bytes)))?;
                Ok((path, bytes))
            });
        match checked {
            Ok((typst_path, bytes)) => {
                self.embedded.insert(typst_path.clone(), bytes);
                PreparedImage::Available { typst_path }
            }
            Err(message) => {
                warnings.push(SilkprintWarning::ImageUnreadable {
                    path: src.to_string(),
                    message,
                });
                PreparedImage::Missing
            }
        }
    }
}

/// Fetch every remote image among `sources`.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_all(sources: &[String]) -> HashMap<String, Result<Vec<u8>, String>> {
    let remote: Vec<&String> = sources.iter().filter(|src| is_remote_image(src)).collect();
    side_by_side(&remote, super::remote::fetch_remote_bytes)
}

#[cfg(target_arch = "wasm32")]
fn fetch_all(_sources: &[String]) -> HashMap<String, Result<Vec<u8>, String>> {
    HashMap::new()
}

/// Run `task` for every address, several at once. A README can have dozens of
/// badges, and each of them is mostly waiting.
#[cfg(not(target_arch = "wasm32"))]
fn side_by_side<T: Send>(
    addresses: &[&String],
    task: impl Fn(&str) -> T + Sync,
) -> HashMap<String, T> {
    const AT_ONCE: usize = 8;
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some(address) = addresses.get(next.fetch_add(1, Ordering::Relaxed)) {
            done.push(((*address).clone(), task(address)));
        }
        done
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..AT_ONCE.min(addresses.len()))
            .map(|_| scope.spawn(work))
            .collect();
        let results = workers.into_iter().filter_map(|worker| worker.join().ok());
        results.flatten().collect()
    })
}

/// Read an image file from the project the document lives in.
fn read_local(src: &str, root_dir: Option<&Path>) -> Result<Vec<u8>, SilkprintWarning> {
    let unreadable = |message: String| SilkprintWarning::ImageUnreadable {
        path: src.to_string(),
        message,
    };
    let path =
        resolve_in_project(Path::new(src), root_dir.unwrap_or(Path::new(""))).map_err(|why| {
            if why == NO_SUCH_FILE {
                SilkprintWarning::ImageNotFound {
                    path: src.to_string(),
                }
            } else {
                unreadable(why.to_string())
            }
        })?;
    // Reading a pipe or a device might never end.
    if !path.is_file() {
        return Err(unreadable("not a file".to_string()));
    }
    std::fs::read(&path).map_err(|err: io::Error| unreadable(err.to_string()))
}

/// Image bytes Typst can read, with the extension that names their format.
fn typst_readable(src: &str, bytes: Vec<u8>) -> Option<(Vec<u8>, &'static str)> {
    match image_extension(src, &bytes) {
        Some(ext) => Some((bytes, ext)),
        None => Some((transcode_to_png(&bytes)?, "png")),
    }
}

/// Convert formats Typst cannot read (BMP, ICO, TIFF) to PNG.
#[cfg(feature = "formats")]
fn transcode_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = image::ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let mut png = io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

#[cfg(not(feature = "formats"))]
fn transcode_to_png(_bytes: &[u8]) -> Option<Vec<u8>> {
    None
}

/// The extension that tells Typst an image's real format, whatever the file
/// is called.
fn image_extension(src: &str, bytes: &[u8]) -> Option<&'static str> {
    match ImageFormat::detect(bytes) {
        Some(ImageFormat::Raster(RasterFormat::Exchange(format))) => Some(match format {
            ExchangeFormat::Png => "png",
            ExchangeFormat::Jpg => "jpg",
            ExchangeFormat::Gif => "gif",
            ExchangeFormat::Webp => "webp",
        }),
        Some(ImageFormat::Vector(VectorFormat::Svg)) => Some("svg"),
        Some(ImageFormat::Vector(VectorFormat::Pdf)) => Some("pdf"),
        Some(ImageFormat::Raster(RasterFormat::Pixel(_))) | None => {
            // Typst looks for the SVG namespace, which some files leave out.
            let ext = Path::new(src).extension()?;
            ext.eq_ignore_ascii_case("svg").then_some("svg")
        }
    }
}

/// What to call a picture that isn't shown: its description, or else the name
/// of its file. Addresses are for programs.
pub fn label<'a>(description: &'a str, src: &str) -> Cow<'a, str> {
    if !description.trim().is_empty() {
        return Cow::Borrowed(description);
    }
    if src.starts_with("data:") {
        return Cow::Borrowed("image");
    }
    let path = src.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit(['/', ':']).next().unwrap_or_default();
    match percent_decode(name) {
        name if name.trim().is_empty() => Cow::Borrowed("image"),
        name => Cow::Owned(name),
    }
}

pub fn is_remote_image(src: &str) -> bool {
    is_http_url(src)
}

#[cfg(all(not(target_arch = "wasm32"), feature = "terminal"))]
pub(crate) fn fetch_remote_image(url: &str) -> Result<(Vec<u8>, String), String> {
    let bytes = super::remote::fetch_remote_bytes(url)?;

    let ext = detect_image_extension(&bytes, "", url)
        .ok_or_else(|| "unsupported or unknown image format".to_string())?;

    Ok((bytes, ext.to_string()))
}

#[cfg(all(not(target_arch = "wasm32"), feature = "terminal"))]
fn detect_image_extension(bytes: &[u8], content_type: &str, url: &str) -> Option<&'static str> {
    let normalized_content_type = content_type
        .split(';')
        .next()
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase();

    match normalized_content_type.as_str() {
        "image/png" => return Some("png"),
        "image/jpeg" => return Some("jpg"),
        "image/gif" => return Some("gif"),
        "image/svg+xml" => return Some("svg"),
        "image/webp" => return Some("webp"),
        _ => {}
    }

    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("webp");
    }
    if looks_like_svg(bytes) {
        return Some("svg");
    }

    extension_from_url(url)
}

#[cfg(all(not(target_arch = "wasm32"), feature = "terminal"))]
fn looks_like_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };

    let trimmed = text.trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
}

#[cfg(all(not(target_arch = "wasm32"), feature = "terminal"))]
fn extension_from_url(url: &str) -> Option<&'static str> {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let path = without_query.rsplit('/').next().unwrap_or(without_query);
    let extension = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)?;

    match extension.as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "gif" => Some("gif"),
        "svg" => Some("svg"),
        "webp" => Some("webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use comrak::Arena;
    use tempfile::tempdir;

    use super::*;
    use crate::render::markdown;

    #[test]
    fn pictures_without_a_description_go_by_their_file_name() {
        for (description, src, expected) in [
            ("a cat", "cat.png", "a cat"),
            ("", "docs/images/two%20cats.png", "two cats.png"),
            (" ", "https://example.com/a/logo.svg?v=1#x", "logo.svg"),
            ("", "asset:OEBPS/cover.jpg", "cover.jpg"),
            ("", "asset:output.png", "output.png"),
            ("", "data:image/png;base64,iVBORw0KGgo/abc", "image"),
            ("", "https://example.com/", "image"),
            ("", "", "image"),
        ] {
            assert_eq!(label(description, src), expected, "{src}");
        }
    }

    #[cfg(feature = "terminal")]
    #[test]
    fn detects_png_extension_from_signature() {
        let bytes = b"\x89PNG\r\n\x1a\nrest";
        assert_eq!(
            detect_image_extension(
                bytes,
                "application/octet-stream",
                "https://example.com/file"
            ),
            Some("png")
        );
    }

    #[test]
    fn typst_only_mode_marks_remote_images_as_skipped() {
        let arena = Arena::new();
        let root = markdown::parse(&arena, "![badge](https://example.com/badge.png)");
        let mut warnings = WarningCollector::new();

        let sources = ImageSources {
            mode: ImageMode::TypstOnly,
            root_dir: None,
            assets: &Assets::default(),
            fonts: &Fonts::load(&[]),
        };
        let images = PreparedImages::prepare(root, sources, &mut warnings);

        assert_eq!(
            images.resolve("https://example.com/badge.png"),
            Some(&PreparedImage::Skipped)
        );
        assert_eq!(warnings.warnings().len(), 1);
        assert!(matches!(
            warnings.warnings()[0],
            SilkprintWarning::RemoteImageSkipped { .. }
        ));
    }

    const PIXEL: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>";

    #[test]
    fn remote_images_are_fetched_side_by_side() {
        use std::sync::{Condvar, Mutex};
        let (waiting, arrived) = (Mutex::new(0), Condvar::new());
        let addresses: Vec<String> = (0..4).map(|n| n.to_string()).collect();
        let met_others = side_by_side(&addresses.iter().collect::<Vec<_>>(), |_| {
            let mut count = waiting.lock().expect("lock");
            *count += 1;
            arrived.notify_all();
            let patience = std::time::Duration::from_secs(10);
            let alone = |count: &mut i32| *count < 4;
            let (_count, waited) = arrived
                .wait_timeout_while(count, patience, alone)
                .expect("lock");
            !waited.timed_out()
        });
        assert_eq!(met_others.len(), 4);
        assert!(met_others.values().all(|met| *met));
    }

    fn prepare(body: &str, root_dir: &Path) -> (PreparedImages, Vec<SilkprintWarning>) {
        prepare_with(body, root_dir, &Assets::default())
    }

    fn prepare_with(
        body: &str,
        root_dir: &Path,
        assets: &Assets,
    ) -> (PreparedImages, Vec<SilkprintWarning>) {
        let arena = Arena::new();
        let root = markdown::parse(&arena, body);
        let mut warnings = WarningCollector::new();
        let sources = ImageSources {
            mode: ImageMode::Compile,
            root_dir: Some(root_dir),
            assets,
            fonts: &Fonts::load(&[]),
        };
        let images = PreparedImages::prepare(root, sources, &mut warnings);
        (images, warnings.into_warnings())
    }

    #[test]
    fn images_come_from_the_repository_and_nowhere_else() {
        let outside = tempdir().expect("tempdir");
        let repo = outside.path().join("repo");
        let docs = repo.join("docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::create_dir(repo.join(".git")).expect("mkdir");
        std::fs::write(repo.join("logo.svg"), PIXEL).expect("write");
        std::fs::write(outside.path().join("private.svg"), PIXEL).expect("write");
        let absolute = outside.path().join("private.svg");
        let absolute = absolute.to_string_lossy();

        let body = format!("![](../logo.svg) ![](../../private.svg) ![]({absolute})");
        let (images, warnings) = prepare(&body, &docs);

        assert!(images.typst_path("../logo.svg").is_some());
        assert_eq!(images.typst_path("../../private.svg"), None);
        assert_eq!(images.typst_path(&absolute), None);
        assert_eq!(images.embedded().len(), 1);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings.iter().all(|warning| matches!(
                warning,
                SilkprintWarning::ImageUnreadable { message, .. } if message == "outside this project"
            )),
            "{warnings:?}"
        );
    }

    #[test]
    fn unusable_images_are_missing_with_a_reason() {
        let dir = tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("folder.png")).expect("mkdir");
        std::fs::write(dir.path().join("broken.png"), b"\x89PNG\r\n\x1a\nnope").expect("write");
        std::fs::write(dir.path().join("notes.png"), "just text").expect("write");
        std::fs::write(dir.path().join("broken.pdf"), "%PDF-1.7 nope").expect("write");
        let linked = PIXEL.replace("/>", "><image href=\"photo.png\"/></svg>");
        std::fs::write(dir.path().join("linked.svg"), linked).expect("write");
        let avatar = "<image width=\"1\" height=\"1\" href=\"data:image/gif;base64,R0lGODlhAQABAAAAAHp6enp6enp6\"/>";
        let avatars = PIXEL.replace("/>", &format!(">{avatar}</svg>"));
        std::fs::write(dir.path().join("avatars.svg"), avatars).expect("write");

        let bad = [
            "folder.png",
            "broken.png",
            "notes.png",
            "broken.pdf",
            "linked.svg",
            "avatars.svg",
            "gone.png",
        ];
        let body: Vec<String> = bad.iter().map(|src| format!("![x]({src})")).collect();
        let (images, warnings) = prepare(&body.join("\n\n"), dir.path());

        for src in bad {
            assert_eq!(images.resolve(src), Some(&PreparedImage::Missing), "{src}");
        }
        assert_eq!(warnings.len(), bad.len(), "{warnings:?}");
        assert!(images.embedded().is_empty());
    }

    #[test]
    fn a_misnamed_image_still_loads() {
        let dir = tempdir().expect("tempdir");
        std::fs::write(dir.path().join("logo.png"), PIXEL).expect("write");
        let (images, warnings) = prepare("![](logo.png)", dir.path());

        assert_eq!(images.typst_path("logo.png"), Some("/__image_0.svg"));
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn asset_images_come_from_memory() {
        let dir = tempdir().expect("tempdir");
        let mut assets = Assets::default();
        let url = assets.insert("cover.svg", PIXEL.as_bytes());

        let (images, warnings) = prepare_with(&format!("![cover]({url})"), dir.path(), &assets);

        assert_eq!(images.typst_path(&url), Some("/__image_0.svg"));
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[cfg(feature = "formats")]
    #[test]
    fn bitmap_formats_typst_lacks_are_transcoded() {
        let dir = tempdir().expect("tempdir");
        let mut bmp = io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .expect("encode bmp");
        std::fs::write(dir.path().join("dot.bmp"), bmp.into_inner()).expect("write");

        let (images, warnings) = prepare("![](dot.bmp)", dir.path());

        assert_eq!(images.typst_path("dot.bmp"), Some("/__image_0.png"));
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}
