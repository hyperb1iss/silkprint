//! Fonts of this computer, for themes that ask for one by its name, and for
//! letters that no bundled font has.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use fontdb::{Database, FaceInfo, ID, Source, Stretch, Style};
use unicode_script::{Script, UnicodeScript};

use crate::render::typst::is_in_formulas;

/// Looking through every font takes a moment, and few documents need it.
static INSTALLED: LazyLock<Database> = LazyLock::new(|| {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    tracing::debug!(faces = fonts.len(), "looked through the installed fonts");
    fonts
});

/// Fonts made for reading, the best first. A computer can have many others with
/// the same letters: for posters, for terminals, or drawn in pixels.
const GOOD: &[&str] = &[
    "Noto Sans",
    "Source Han Sans",
    "PingFang",
    "Hiragino Sans",
    "Yu Gothic",
    "Meiryo",
    "Microsoft YaHei",
    "Microsoft JhengHei",
    "Malgun Gothic",
    "Apple SD Gothic Neo",
    "Geeza Pro",
    "Segoe UI",
    "Arial",
    "Helvetica",
    "Noto Serif",
    "Liberation Sans",
    "DejaVu Sans",
];

/// These claim to have every letter there is, and draw a box for each.
const BLANK: &[&str] = &["LastResort", "Last Resort", "Adobe Blank", "NotDef"];

/// More than one is needed when no font has all the letters of a script.
const FONTS_PER_SCRIPT: usize = 3;

/// The font files of a family. The database only knows "Lato" and not "Lato
/// Light", so without such a family these are those with a shorter name, for
/// the caller to choose from.
pub fn files_of(family: &str) -> Vec<Vec<u8>> {
    let files = files_with(|known| known.eq_ignore_ascii_case(family));
    if !files.is_empty() {
        return files;
    }
    files_with(|known| {
        let start = family.get(..known.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(known))
    })
}

fn files_with(is_name: impl Fn(&str) -> bool) -> Vec<Vec<u8>> {
    let mut seen = BTreeSet::new();
    INSTALLED
        .faces()
        .filter(|face| face.families.iter().any(|(name, _)| is_name(name)))
        // One file can have several faces.
        .filter(|face| match &face.source {
            Source::File(path) | Source::SharedFile(path, _) => seen.insert(path.clone()),
            Source::Binary(_) => true,
        })
        .filter_map(|face| INSTALLED.with_face_data(face.id, |data, _| data.to_vec()))
        .collect()
}

/// The regular and bold faces that together have the most of `letters`: font
/// files, and which of the fonts in the file to take.
pub fn faces_with(letters: &BTreeSet<char>, language: Option<&str>) -> Vec<(Vec<u8>, u32)> {
    let mut scripts: BTreeMap<&str, BTreeSet<char>> = BTreeMap::new();
    for &letter in letters {
        scripts.entry(script(letter)).or_default().insert(letter);
    }
    let families = families_with(letters);
    let region = EastAsia::of(letters, language);

    let mut faces: Vec<ID> = Vec::new();
    for mut letters in scripts.into_values() {
        for _ in 0..FONTS_PER_SCRIPT {
            let Some(family) = best(&families, &letters, region) else {
                break;
            };
            letters.retain(|letter| !family.letters.contains(letter));
            faces.extend(family.regular_and_bold());
        }
    }
    let mut seen = BTreeSet::new();
    faces.retain(|id| seen.insert(id.to_string()));
    faces
        .into_iter()
        .filter_map(|id| INSTALLED.with_face_data(id, |data, index| (data.to_vec(), index)))
        .collect()
}

/// Chinese, Japanese, and Korean mix several scripts in one sentence, which
/// should come from one font.
fn script(letter: char) -> &'static str {
    match letter.script() {
        Script::Han | Script::Hiragana | Script::Katakana | Script::Hangul | Script::Bopomofo => {
            "East Asian"
        }
        script => script.full_name(),
    }
}

struct Family<'a> {
    name: &'a str,
    faces: Vec<&'a FaceInfo>,
    /// Which of the letters in question it has.
    letters: BTreeSet<char>,
}

fn families_with(letters: &BTreeSet<char>) -> Vec<Family<'static>> {
    let mut families: BTreeMap<&str, Vec<&FaceInfo>> = BTreeMap::new();
    for face in INSTALLED.faces() {
        if face.style == Style::Normal
            && face.stretch == Stretch::Normal
            && let Some((name, _)) = face.families.first()
            && !BLANK.iter().any(|blank| name.contains(blank))
        {
            families.entry(name).or_default().push(face);
        }
    }
    families
        .into_iter()
        .filter_map(|(name, faces)| {
            let regular = closest(&faces, 400)?;
            let letters = INSTALLED.with_face_data(regular.id, |data, index| {
                let face = ttf_parser::Face::parse(data, index).ok()?;
                let is_for_formulas = face.tables().math.is_some();
                let has = |letter: &char| {
                    face.glyph_index(*letter).is_some()
                        && (!is_for_formulas || is_in_formulas(*letter))
                };
                Some(letters.iter().copied().filter(has).collect::<BTreeSet<_>>())
            })??;
            (!letters.is_empty()).then_some(Family {
                name,
                faces,
                letters,
            })
        })
        .collect()
}

impl Family<'_> {
    fn regular_and_bold(&self) -> impl Iterator<Item = ID> {
        [400, 700]
            .into_iter()
            .filter_map(|weight| closest(&self.faces, weight))
            .map(|face| face.id)
    }
}

fn closest<'a>(faces: &[&'a FaceInfo], weight: u16) -> Option<&'a FaceInfo> {
    faces
        .iter()
        .min_by_key(|face| face.weight.0.abs_diff(weight))
        .copied()
}

/// The family to set `letters` in. One that lacks a few of them wins over one
/// that has them all but isn't made for reading.
fn best<'a>(
    families: &'a [Family<'a>],
    letters: &BTreeSet<char>,
    region: EastAsia,
) -> Option<&'a Family<'a>> {
    let count = |family: &Family<'_>| family.letters.intersection(letters).count();
    let most = families.iter().map(count).max().filter(|most| *most > 0)?;
    families
        .iter()
        .filter(|family| count(family) * 5 >= most * 4)
        .min_by_key(|family| {
            let good = GOOD.iter().position(|good| family.name.starts_with(good));
            (
                region.rank(family.name),
                family.name.contains("Mono"),
                good.unwrap_or(GOOD.len()),
                Reverse(count(family)),
                family.name.len(),
            )
        })
}

/// The same Chinese character is drawn differently from country to country.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EastAsia {
    Japan,
    Korea,
    Taiwan,
    HongKong,
    China,
}

impl EastAsia {
    fn of(letters: &BTreeSet<char>, language: Option<&str>) -> Self {
        let language = language.unwrap_or_default().to_ascii_lowercase();
        let has = |wanted: &[Script]| letters.iter().any(|c| wanted.contains(&c.script()));
        match language.split('-').next() {
            Some("ja") => Self::Japan,
            Some("ko") => Self::Korea,
            Some("zh") if language.ends_with("-tw") => Self::Taiwan,
            Some("zh") if language.ends_with("-hk") || language.ends_with("-mo") => Self::HongKong,
            Some("zh") => Self::China,
            _ if has(&[Script::Hiragana, Script::Katakana]) => Self::Japan,
            _ if has(&[Script::Hangul]) => Self::Korea,
            _ if has(&[Script::Bopomofo]) => Self::Taiwan,
            _ => Self::China,
        }
    }

    /// How far from the best a family is.
    fn rank(self, family: &str) -> usize {
        let names: &[&str] = match self {
            Self::Japan => &[" JP", "Hiragino Sans", "Yu Gothic", "Meiryo"],
            Self::Korea => &[" KR", "Malgun Gothic", "Apple SD Gothic Neo", "Nanum"],
            Self::Taiwan => &[" TC", "Microsoft JhengHei", " HK"],
            Self::HongKong => &[" HK", " TC", "Microsoft JhengHei"],
            Self::China => &[" SC", "Microsoft YaHei", "Hiragino Sans GB"],
        };
        let place = names.iter().position(|name| family.contains(name));
        place.unwrap_or(names.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn family(name: &'static str, letters: &str) -> Family<'static> {
        Family {
            name,
            faces: Vec::new(),
            letters: letters.chars().collect(),
        }
    }

    fn pick(families: &[Family<'_>], letters: &str) -> Option<String> {
        let letters: BTreeSet<char> = letters.chars().collect();
        let region = EastAsia::of(&letters, None);
        best(families, &letters, region).map(|family| family.name.to_string())
    }

    #[test]
    fn installed_fonts_are_found_by_name() {
        assert_eq!(files_of("No Such Font").len(), 0);
        // Not every computer that builds this has fonts.
        if let Some(face) = INSTALLED.faces().next() {
            let name = &face.families[0].0;
            assert!(!files_of(&name.to_uppercase()).is_empty(), "{name}");
        }
    }

    #[test]
    fn a_font_for_reading_wins() {
        let fonts = [
            family("Arabic Newspaper", "مرحبا"),
            family("DejaVu Sans Mono", "مرحبا"),
            family("DejaVu Sans", "مرحبا"),
            family("Noto Sans Arabic", "مرحبا"),
        ];
        assert_eq!(pick(&fonts, "مرحبا").as_deref(), Some("Noto Sans Arabic"));
        assert_eq!(pick(&fonts[..3], "مرحبا").as_deref(), Some("DejaVu Sans"));
        assert_eq!(pick(&fonts, "שלום"), None);
    }

    #[test]
    fn one_rare_letter_does_not_bring_in_a_pixel_font() {
        let fonts = [
            family("Unifont", "שלוםאבג"),
            family("Noto Sans Hebrew", "שלוםאב"),
        ];
        assert_eq!(pick(&fonts, "שלוםאבג").as_deref(), Some("Noto Sans Hebrew"));
        assert_eq!(pick(&fonts, "ג").as_deref(), Some("Unifont"));
    }

    #[test]
    fn chinese_characters_look_like_those_of_their_country() {
        let fonts = ["SC", "HK", "TC", "JP", "KR"].map(|region| {
            let name = format!("Noto Sans CJK {region}");
            family(Box::leak(name.into_boxed_str()), "直漢字テ한")
        });
        assert_eq!(pick(&fonts, "直漢字").as_deref(), Some("Noto Sans CJK SC"));
        assert_eq!(pick(&fonts, "直漢テ").as_deref(), Some("Noto Sans CJK JP"));
        assert_eq!(pick(&fonts, "漢한").as_deref(), Some("Noto Sans CJK KR"));
        let letters = BTreeSet::from(['直']);
        for (language, name) in [("zh-TW", "TC"), ("zh-HK", "HK"), ("ko", "KR")] {
            let family = best(&fonts, &letters, EastAsia::of(&letters, Some(language)));
            let family = family.map(|family| family.name);
            assert!(
                family.is_some_and(|it| it.ends_with(name)),
                "{language}: {family:?}"
            );
        }
        assert_eq!(EastAsia::of(&letters, Some("zh-TW")), EastAsia::Taiwan);
        assert_eq!(EastAsia::of(&letters, Some("ja")), EastAsia::Japan);
    }
}
