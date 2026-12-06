//! Parse ROM file names that follow No-Intro, Redump or TOSEC conventions.
//!
//! Examples:
//! - `Legend of Zelda, The - A Link to the Past (USA) (Rev 1).zip`
//! - `Final Fantasy VII (Europe) (En,Fr,De) (Disc 2).7z`
//! - `Zelda (1991)(Le Chat Cyril)(fr)`

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// A region that a release is for. The order of the enum has no meaning;
/// the user's region priority list sets the preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Region {
    Usa,
    Europe,
    Japan,
    World,
    Australia,
    Uk,
    Canada,
    Brazil,
    Korea,
    China,
    Asia,
    France,
    Germany,
    Spain,
    Italy,
    Netherlands,
    Sweden,
    Russia,
    Unknown,
}

impl Region {
    pub const ALL: [Region; 18] = [
        Region::Usa,
        Region::Europe,
        Region::Japan,
        Region::World,
        Region::Australia,
        Region::Uk,
        Region::Canada,
        Region::Brazil,
        Region::Korea,
        Region::China,
        Region::Asia,
        Region::France,
        Region::Germany,
        Region::Spain,
        Region::Italy,
        Region::Netherlands,
        Region::Sweden,
        Region::Russia,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Region::Usa => "USA",
            Region::Europe => "Europe",
            Region::Japan => "Japan",
            Region::World => "World",
            Region::Australia => "Australia",
            Region::Uk => "UK",
            Region::Canada => "Canada",
            Region::Brazil => "Brazil",
            Region::Korea => "Korea",
            Region::China => "China",
            Region::Asia => "Asia",
            Region::France => "France",
            Region::Germany => "Germany",
            Region::Spain => "Spain",
            Region::Italy => "Italy",
            Region::Netherlands => "Netherlands",
            Region::Sweden => "Sweden",
            Region::Russia => "Russia",
            Region::Unknown => "Unknown",
        }
    }

    /// Parse one region word as it appears in names, flags or site labels.
    pub fn parse(word: &str) -> Option<Region> {
        let w = word.trim().to_ascii_lowercase();
        Some(match w.as_str() {
            "usa" | "us" | "u" | "america" | "ntsc-u" | "north america" => Region::Usa,
            "europe" | "eur" | "e" | "pal" | "eu" => Region::Europe,
            "japan" | "jpn" | "jp" | "j" | "ntsc-j" | "ja" => Region::Japan,
            "world" | "w" => Region::World,
            "australia" | "aus" | "au" => Region::Australia,
            "uk" | "united kingdom" | "england" | "gb" => Region::Uk,
            "canada" | "ca" => Region::Canada,
            "brazil" | "br" => Region::Brazil,
            "korea" | "kor" | "kr" | "k" => Region::Korea,
            "china" | "cn" | "ch" | "taiwan" | "hong kong" => Region::China,
            "asia" | "as" => Region::Asia,
            "france" | "fr" => Region::France,
            "germany" | "de" => Region::Germany,
            "spain" | "es" => Region::Spain,
            "italy" | "it" => Region::Italy,
            "netherlands" | "nl" | "holland" => Region::Netherlands,
            "sweden" | "se" | "scandinavia" => Region::Sweden,
            "russia" | "ru" => Region::Russia,
            "unknown" => Region::Unknown,
            _ => return None,
        })
    }
}

/// Status tags that change how useful a release is to most users.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseFlags {
    pub beta: bool,
    pub proto: bool,
    pub demo: bool,
    pub unlicensed: bool,
    pub hack: bool,
    pub bad_dump: bool,
    pub translation: bool,
    pub pirate: bool,
    pub alternate: bool,
}

impl ReleaseFlags {
    /// True when the release is a normal retail dump.
    pub fn is_clean(&self) -> bool {
        !(self.beta
            || self.proto
            || self.demo
            || self.hack
            || self.bad_dump
            || self.pirate
            || self.alternate)
    }
}

/// The parts of a ROM file name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedName {
    /// The title as written, without tags, for example
    /// `Legend of Zelda, The - A Link to the Past`.
    pub title: String,
    /// The title in natural order, for example
    /// `The Legend of Zelda - A Link to the Past`.
    pub display_title: String,
    pub regions: Vec<Region>,
    pub languages: Vec<String>,
    /// 0 for the first release; `Rev 1` gives 1, `v1.1` gives 11.
    pub revision: u32,
    pub version_label: Option<String>,
    pub disc: Option<u32>,
    pub flags: ReleaseFlags,
    /// All tags that the parser did not use, for display.
    pub extra_tags: Vec<String>,
}

const ROM_EXTENSIONS: &[&str] = &[
    "zip", "7z", "rar", "chd", "iso", "cso", "rvz", "wbfs", "nkit", "gcz", "bin", "cue", "nes",
    "sfc", "smc", "z64", "n64", "v64", "gb", "gbc", "gba", "nds", "3ds", "cia", "md", "gen", "sms",
    "gg", "32x", "pce", "a26", "a52", "a78", "lnx", "jag", "ws", "wsc", "ngp", "ngc", "vb", "adf",
    "dsk", "d64", "t64", "tap", "st", "pbp", "nsp", "xci", "rpx", "wux", "wua",
];

/// Remove a known ROM or archive extension from a file name.
pub fn strip_extension(name: &str) -> &str {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    if let Some((stem, ext)) = file.rsplit_once('.')
        && ROM_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    {
        return stem;
    }
    file
}

/// Parse a file name or title in No-Intro, Redump or TOSEC style.
pub fn parse_name(raw: &str) -> ParsedName {
    let stem = strip_extension(raw).trim();
    let tag_start = stem.find(['(', '[']).unwrap_or(stem.len());
    let title = stem[..tag_start].trim().trim_end_matches(['-', '_']).trim();
    let mut parsed = ParsedName {
        title: title.to_string(),
        display_title: clean_title(title),
        ..ParsedName::default()
    };

    for (bracket, tag) in tags(&stem[tag_start..]) {
        apply_tag(&mut parsed, bracket, tag.trim());
    }
    parsed.regions.dedup();
    parsed
}

/// Iterate over `(tag)` and `[tag]` groups. The flag is true for `[...]`.
fn tags(rest: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let close = match c {
            '(' => ')',
            '[' => ']',
            _ => continue,
        };
        let start = i + 1;
        let mut end = rest.len();
        for (j, d) in chars.by_ref() {
            if d == close {
                end = j;
                break;
            }
        }
        out.push((c == '[', &rest[start..end.min(rest.len())]));
    }
    out
}

fn apply_tag(parsed: &mut ParsedName, square: bool, tag: &str) {
    let lower = tag.to_ascii_lowercase();
    if square {
        // TOSEC and GoodTools dump flags.
        let short = |prefix: char| {
            lower.starts_with(prefix)
                && lower[1..]
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == ' ' || c.is_alphabetic())
                && (lower.len() <= 3 || lower.as_bytes().get(1) == Some(&b' '))
        };
        match lower.as_str() {
            "!" => {}
            _ if tag.starts_with("T+") || tag.starts_with("T-") => parsed.flags.translation = true,
            _ if lower.starts_with("hack") => parsed.flags.hack = true,
            _ if short('b') => parsed.flags.bad_dump = true,
            _ if short('h') || short('t') || short('f') || short('o') => parsed.flags.hack = true,
            _ if short('p') => parsed.flags.pirate = true,
            _ if short('a') => parsed.flags.alternate = true,
            _ => parsed.extra_tags.push(format!("[{tag}]")),
        }
        return;
    }

    // Regions: "USA", "USA, Europe", "Japan, Korea".
    let parts: Vec<&str> = tag.split(',').map(str::trim).collect();
    let regions: Vec<Region> = parts.iter().filter_map(|p| Region::parse(p)).collect();
    if !regions.is_empty() && regions.len() == parts.len() && !is_language_list(&parts) {
        parsed.regions.extend(regions);
        return;
    }
    if is_language_list(&parts) {
        // TOSEC uses a lower-case single language, "(fr)", that also names a region.
        if parts.len() == 1
            && tag.chars().all(|c| c.is_ascii_lowercase())
            && parsed.regions.is_empty()
            && let Some(region) = Region::parse(tag)
        {
            parsed.regions.push(region);
        }
        parsed.languages.extend(parts.iter().map(|p| p.to_string()));
        return;
    }

    if let Some(rev) = lower.strip_prefix("rev ") {
        parsed.revision = revision_number(rev);
        parsed.version_label = Some(tag.to_string());
        return;
    }
    if lower.starts_with('v') && lower[1..].starts_with(|c: char| c.is_ascii_digit()) {
        parsed.revision = revision_number(&lower[1..]);
        parsed.version_label = Some(tag.to_string());
        return;
    }
    if let Some(disc) = lower
        .strip_prefix("disc ")
        .or_else(|| lower.strip_prefix("disk "))
    {
        parsed.disc = disc.split_whitespace().next().and_then(|d| d.parse().ok());
        return;
    }
    match lower.as_str() {
        _ if lower.starts_with("beta") || lower.starts_with("debug") => parsed.flags.beta = true,
        _ if lower.starts_with("proto") => parsed.flags.proto = true,
        _ if lower.starts_with("demo")
            || lower == "sample"
            || lower.starts_with("kiosk")
            || lower.contains("trial") =>
        {
            parsed.flags.demo = true
        }
        "unl" | "unlicensed" | "aftermarket" | "homebrew" | "pd" => parsed.flags.unlicensed = true,
        "pirate" => parsed.flags.pirate = true,
        _ if lower.contains("hack") => parsed.flags.hack = true,
        _ if lower.starts_with("tr ") || lower.contains("translat") => {
            parsed.flags.translation = true
        }
        _ => parsed.extra_tags.push(format!("({tag})")),
    }
}

fn is_language_list(parts: &[&str]) -> bool {
    // No-Intro writes "En", "Fr"; TOSEC writes "fr"; both have a lower-case
    // second letter, which keeps "UK" a region.
    parts.iter().all(|p| {
        let b = p.trim().as_bytes();
        let code =
            |b: &[u8]| b.len() == 2 && b[0].is_ascii_alphabetic() && b[1].is_ascii_lowercase();
        code(b) || (b.len() == 5 && b[2] == b'-' && code(&b[..2]))
    })
}

fn revision_number(text: &str) -> u32 {
    let digits: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if let Ok(n) = digits.parse::<u32>() {
        return n;
    }
    // Rev A, Rev B ...
    digits
        .chars()
        .next()
        .filter(char::is_ascii_alphabetic)
        .map(|c| (c.to_ascii_uppercase() as u32).saturating_sub('A' as u32) + 1)
        .unwrap_or(0)
}

/// Move a trailing article to the front: `Legend of Zelda, The - X` gives
/// `The Legend of Zelda - X`.
pub fn natural_title(title: &str) -> String {
    let split = [title.find(" - "), title.find(": ")]
        .into_iter()
        .flatten()
        .min();
    let (head, tail) = match split {
        Some(i) => (&title[..i], &title[i..]),
        None => (title, ""),
    };
    for article in [
        "The", "A", "An", "Le", "La", "Les", "Der", "Die", "Das", "El", "Il",
    ] {
        let suffix = format!(", {article}");
        if let Some(base) = head.strip_suffix(&suffix) {
            return format!("{article} {base}{tail}");
        }
    }
    title.to_string()
}

/// The title for display: article in front and the first subtitle
/// separator written as a colon, for example
/// `Legend of Zelda, The - A Link to the Past` gives
/// `The Legend of Zelda: A Link to the Past`.
pub fn clean_title(title: &str) -> String {
    natural_title(title).replacen(" - ", ": ", 1)
}

/// A key that is equal for the same game across sites and naming styles.
///
/// It lower-cases, removes accents and punctuation, moves articles, drops
/// leading articles and writes small Roman numerals as digits.
pub fn match_key(title: &str) -> String {
    let natural = natural_title(title);
    let folded: String = natural
        .nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .replace('&', " and ")
        .replace('+', " plus ");
    let words: Vec<String> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(roman_to_digit)
        .collect();
    let words: Vec<&str> = words
        .iter()
        .map(String::as_str)
        .enumerate()
        .filter(|(i, w)| !(*i == 0 && matches!(*w, "the" | "a" | "an")))
        .map(|(_, w)| w)
        .collect();
    words.join(" ")
}

/// Search words for a title or query: the match key split on spaces.
pub fn words(text: &str) -> Vec<String> {
    match_key(text)
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn roman_to_digit(word: &str) -> String {
    match word {
        "ii" => "2",
        "iii" => "3",
        "iv" => "4",
        "vi" => "6",
        "vii" => "7",
        "viii" => "8",
        "ix" => "9",
        "xi" => "11",
        "xii" => "12",
        "xiii" => "13",
        _ => word,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_no_intro_names() {
        let p = parse_name("Legend of Zelda, The - A Link to the Past (USA) (Rev 1).zip");
        assert_eq!(p.title, "Legend of Zelda, The - A Link to the Past");
        assert_eq!(p.display_title, "The Legend of Zelda: A Link to the Past");
        assert_eq!(p.regions, vec![Region::Usa]);
        assert_eq!(p.revision, 1);
        assert!(p.flags.is_clean());
    }

    #[test]
    fn parses_languages_discs_and_flags() {
        let p = parse_name("Final Fantasy VII (Europe) (En,Fr,De) (Disc 2).7z");
        assert_eq!(p.regions, vec![Region::Europe]);
        assert_eq!(p.languages, vec!["En", "Fr", "De"]);
        assert_eq!(p.disc, Some(2));

        let p = parse_name("Super Mario 64 (USA) (Beta) [b].z64");
        assert!(p.flags.beta && p.flags.bad_dump);
        assert!(!p.flags.is_clean());

        let p = parse_name("Mother 3 (Japan) [T+Eng1.3].gba");
        assert!(p.flags.translation);
    }

    #[test]
    fn parses_multi_region_and_tosec() {
        let p = parse_name("Sonic the Hedgehog (USA, Europe).md");
        assert_eq!(p.regions, vec![Region::Usa, Region::Europe]);

        let p = parse_name("Zelda (1991)(Le Chat Cyril)(fr).zip");
        assert_eq!(p.title, "Zelda");
        assert_eq!(p.regions, vec![Region::France]);
    }

    #[test]
    fn match_keys_agree_across_styles() {
        assert_eq!(
            match_key("Legend of Zelda, The - A Link to the Past"),
            match_key("The Legend of Zelda: A Link to the Past")
        );
        assert_eq!(
            match_key("Legend of Zelda, The - A Link to the Past"),
            match_key("Legend of Zelda, The: A Link to the Past")
        );
        assert_eq!(match_key("Final Fantasy VII"), match_key("final fantasy 7"));
        assert_eq!(match_key("Pokémon Red"), "pokemon red");
        assert_eq!(match_key("Banjo & Kazooie"), "banjo and kazooie");
    }
}
