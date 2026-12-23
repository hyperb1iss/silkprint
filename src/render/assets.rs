//! In-memory files that belong to a document.
//!
//! Formats that carry their own images (EPUB, DOCX, notebooks, `data:` URIs)
//! have no files on disk to point at, so the converted Markdown refers to them
//! as `asset:<key>` and the bytes travel alongside it in an [`Assets`].

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

/// URL scheme of asset references inside a document body.
pub const ASSET_SCHEME: &str = "asset:";

/// Files addressed by `asset:<key>` URLs. Cloning shares the bytes.
#[derive(Clone, Default)]
pub struct Assets {
    files: Arc<BTreeMap<String, Arc<[u8]>>>,
    /// How many files asked for each name, so that the next one doesn't have to
    /// try all the numbers that are taken.
    repeats: HashMap<String, usize>,
}

impl Assets {
    /// Store `bytes` under a key derived from `name`, returning its URL.
    ///
    /// The key keeps only characters that need no escaping in Markdown or in a
    /// URL, and gains a numeric suffix when another file already has the name.
    pub fn insert(&mut self, name: &str, bytes: impl Into<Arc<[u8]>>) -> String {
        let name = sanitize_key(name);
        let mut key = name.clone();
        while self.files.contains_key(&key) {
            let suffix = self.repeats.entry(name.clone()).or_insert(1);
            *suffix += 1;
            key = match name.rsplit_once('.') {
                Some((stem, ext)) => format!("{stem}-{suffix}.{ext}"),
                None => format!("{name}-{suffix}"),
            };
        }
        let url = format!("{ASSET_SCHEME}{key}");
        Arc::make_mut(&mut self.files).insert(key, bytes.into());
        url
    }

    /// Bytes behind an `asset:<key>` URL. `None` for any other URL.
    pub fn get(&self, url: &str) -> Option<&Arc<[u8]>> {
        self.files.get(url.strip_prefix(ASSET_SCHEME)?)
    }

    /// Tells the content behind a URL from any other. `None` for the URL of
    /// something else.
    pub fn fingerprint(&self, url: &str) -> Option<u64> {
        let mut hasher = DefaultHasher::new();
        self.get(url)?.hash(&mut hasher);
        Some(hasher.finish())
    }

    /// The file behind a URL as a `data:` URI, for output that can't carry
    /// files alongside. `None` when it isn't an image browsers show.
    #[cfg(feature = "formats")]
    pub fn data_uri(&self, url: &str) -> Option<String> {
        use base64::Engine as _;

        let bytes = self.get(url)?;
        let kind = match bytes.as_ref() {
            [0x89, b'P', b'N', b'G', ..] => "png",
            [0xff, 0xd8, ..] => "jpeg",
            [b'G', b'I', b'F', ..] => "gif",
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => "webp",
            _ => return None,
        };
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        Some(format!("data:image/{kind};base64,{data}"))
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// URLs of every stored file, in key order.
    pub fn urls(&self) -> impl Iterator<Item = String> + '_ {
        self.files.keys().map(|key| format!("{ASSET_SCHEME}{key}"))
    }
}

impl fmt::Debug for Assets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.files.iter().map(|(key, bytes)| (key, bytes.len())))
            .finish()
    }
}

fn sanitize_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '/') {
            key.push(ch);
        } else if !key.ends_with('-') {
            key.push('-');
        }
    }
    let key = key.trim_matches(['-', '/']);
    if key.is_empty() {
        "file".to_string()
    } else {
        key.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_bytes_come_back_through_their_url() {
        let mut assets = Assets::default();
        let url = assets.insert("images/cover art.png", vec![1, 2, 3]);

        assert_eq!(url, "asset:images/cover-art.png");
        assert_eq!(assets.get(&url).map(AsRef::as_ref), Some(&[1, 2, 3][..]));
        assert!(assets.get("images/cover-art.png").is_none());
        assert!(assets.get("asset:other.png").is_none());
    }

    #[test]
    fn colliding_names_keep_both_files() {
        let mut assets = Assets::default();
        let first = assets.insert("a b.png", vec![1]);
        let second = assets.insert("a-b.png", vec![2]);

        assert_ne!(first, second);
        assert_eq!(second, "asset:a-b-2.png");
        assert_eq!(assets.len(), 2);
    }

    #[test]
    fn many_files_can_ask_for_one_name() {
        let mut assets = Assets::default();
        assets.insert("a-3.png", vec![]);
        let urls: Vec<String> = (0..100_000)
            .map(|_| assets.insert("a.png", vec![]))
            .collect();

        assert_eq!(urls[..3], ["asset:a.png", "asset:a-2.png", "asset:a-4.png"]);
        assert_eq!(assets.len(), 100_001);
    }

    #[test]
    fn clones_share_bytes_and_diverge_on_write() {
        let mut assets = Assets::default();
        let url = assets.insert("a.png", vec![1]);
        let snapshot = assets.clone();
        assets.insert("b.png", vec![2]);

        assert_eq!(snapshot.len(), 1);
        let shared = snapshot
            .get(&url)
            .zip(assets.get(&url))
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
        assert!(shared);
    }

    #[test]
    fn hostile_names_reduce_to_plain_keys() {
        let mut assets = Assets::default();
        assert_eq!(assets.insert("\"><script>", vec![]), "asset:script");
        assert_eq!(assets.insert("///", vec![]), "asset:file");
    }
}
