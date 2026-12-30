//! Deduplication, clean-up and ranking.
//!
//! 1. Rows for the same file (equal checksums, or equal file name and size)
//!    become one `Part` with several mirrors.
//! 2. Parts that differ only in their disc number become one `Version`
//!    (a multi-disc release downloads all its discs).
//! 3. Versions of the same game on the same platform (same match key)
//!    become one `GameGroup` with a clean title.
//! 4. Versions are ranked by region preference, release status, revision
//!    and source; groups are ranked by search score.

use std::cell::OnceCell;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::{Fetch, RomEntry, SourceId};
use crate::naming::{Region, match_key};
use crate::platform::Platform;
use crate::search::Query;
use crate::settings::{HideFilters, Settings};

/// One file, available from one or more sources.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Part {
    pub disc: Option<u32>,
    /// The best mirror first: direct downloads before browser pages.
    pub mirrors: Vec<RomEntry>,
}

impl Part {
    pub fn best(&self) -> &RomEntry {
        &self.mirrors[0]
    }

    /// The first mirror that ROMFetcher can download itself.
    pub fn downloadable(&self) -> Option<&RomEntry> {
        self.mirrors
            .iter()
            .find(|m| !matches!(m.fetch, Fetch::Browser { .. }))
    }
}

/// One release of a game: one file, or one file for each disc.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    /// Sorted by disc number.
    pub parts: Vec<Part>,
}

impl Version {
    /// The first part's best mirror, for display.
    pub fn best(&self) -> &RomEntry {
        self.parts[0].best()
    }

    pub fn can_download(&self) -> bool {
        self.parts.iter().all(|p| p.downloadable().is_some())
    }

    pub fn total_size(&self) -> Option<u64> {
        self.parts.iter().map(|p| p.best().size).sum()
    }

    /// Every source that has at least one part of this version.
    pub fn sources(&self) -> Vec<SourceId> {
        let mut out: Vec<SourceId> = self
            .parts
            .iter()
            .flat_map(|p| p.mirrors.iter().map(|m| m.source))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// A short description: `USA · Rev 1 · En, Fr · 3 discs`.
    pub fn label(&self) -> String {
        let p = &self.best().parsed;
        let mut bits: Vec<String> = Vec::new();
        bits.push(if p.regions.is_empty() {
            "Region unknown".into()
        } else {
            p.regions
                .iter()
                .map(|r| r.label())
                .collect::<Vec<_>>()
                .join(", ")
        });
        if let Some(v) = &p.version_label {
            bits.push(v.clone());
        }
        if !p.languages.is_empty() {
            bits.push(p.languages.join(", "));
        }
        let f = &p.flags;
        for (on, text) in [
            (f.beta, "Beta"),
            (f.proto, "Prototype"),
            (f.demo, "Demo"),
            (f.unlicensed, "Unlicensed"),
            (f.hack, "Hack"),
            (f.translation, "Translation"),
            (
                f.bad_dump || f.pirate || f.alternate,
                "Bad or alternative dump",
            ),
        ] {
            if on {
                bits.push(text.into());
            }
        }
        bits.extend(
            p.extra_tags
                .iter()
                .map(|t| t.trim_matches(['(', ')', '[', ']']).to_string()),
        );
        if self.parts.len() > 1 {
            bits.push(format!("{} discs", self.parts.len()));
        }
        bits.join(" · ")
    }

    pub fn regions(&self) -> &[Region] {
        &self.best().parsed.regions
    }
}

/// One game on one platform, with all its versions.
#[derive(Clone, Debug)]
pub struct GameGroup {
    /// A clean title, for example `The Legend of Zelda: A Link to the Past`.
    pub title: String,
    pub platform: Platform,
    pub score: f32,
    /// The preferred version first.
    pub versions: Vec<Version>,
}

impl GameGroup {
    pub fn best(&self) -> &Version {
        &self.versions[0]
    }

    pub fn sources(&self) -> Vec<SourceId> {
        let mut out: Vec<SourceId> = self.versions.iter().flat_map(Version::sources).collect();
        out.sort();
        out.dedup();
        out
    }
}

pub fn hidden(entry: &RomEntry, hide: &HideFilters) -> bool {
    let f = &entry.parsed.flags;
    (hide.betas_and_protos && (f.beta || f.proto))
        || (hide.demos && f.demo)
        || (hide.hacks_and_translations && (f.hack || f.translation))
        || (hide.bad_dumps && (f.bad_dump || f.pirate || f.alternate))
        || (hide.unlicensed && f.unlicensed)
}

/// Group, deduplicate, clean and rank search results.
pub fn group_results(query: &str, entries: Vec<RomEntry>, settings: &Settings) -> Vec<GameGroup> {
    let q = Query::new(query);

    // Step 1: merge identical files into parts.
    let mut parts: Vec<Part> = Vec::new();
    // The match key of each part's first row, made at most once and only when
    // a file name or size is missing.
    let mut keys: Vec<OnceCell<String>> = Vec::new();
    for entry in entries.into_iter().filter(|e| !hidden(e, &settings.hide)) {
        let key = OnceCell::new();
        let found = parts
            .iter()
            .zip(&keys)
            .position(|(p, part_key)| same_file(p.best(), part_key, &entry, &key));
        match found {
            Some(i) => parts[i].mirrors.push(entry),
            None => {
                parts.push(Part {
                    disc: entry.parsed.disc,
                    mirrors: vec![entry],
                });
                keys.push(key);
            }
        }
    }
    for p in &mut parts {
        p.mirrors.sort_by_key(|m| {
            (
                matches!(m.fetch, Fetch::Browser { .. }),
                m.source.priority(),
            )
        });
    }

    // Step 2: join the discs of one release.
    let mut versions: Vec<Version> = Vec::new();
    let mut by_release: HashMap<(Platform, SourceId, String), usize> = HashMap::new();
    for part in parts {
        let e = part.best();
        if part.disc.is_none() {
            versions.push(Version { parts: vec![part] });
            continue;
        }
        let key = (e.platform, e.source, release_key(&e.name));
        match by_release.get(&key) {
            Some(&i) if !versions[i].parts.iter().any(|p| p.disc == part.disc) => {
                versions[i].parts.push(part)
            }
            _ => {
                by_release.insert(key, versions.len());
                versions.push(Version { parts: vec![part] });
            }
        }
    }
    for v in &mut versions {
        v.parts.sort_by_key(|p| p.disc);
    }

    // Step 3: group versions by game.
    let mut groups: Vec<GameGroup> = Vec::new();
    let mut by_game: HashMap<(Platform, String), usize> = HashMap::new();
    for v in versions {
        let e = v.best();
        let key = (e.platform, match_key(&e.parsed.title));
        match by_game.get(&key) {
            Some(&i) => groups[i].versions.push(v),
            None => {
                by_game.insert(key, groups.len());
                groups.push(GameGroup {
                    title: e.parsed.display_title.clone(),
                    platform: e.platform,
                    // -1: the site found it, but the title does not match.
                    score: q.score(&e.parsed.title).unwrap_or(-1.0),
                    versions: vec![v],
                });
            }
        }
    }

    // Sites also return loose matches ("Final Fantasy Adventure" for "final
    // fantasy x"). Keep them only when no title matches the query.
    if groups.iter().any(|g| g.score >= 0.0) {
        groups.retain(|g| g.score >= 0.0);
    }

    // Step 4: rank versions, then games.
    for g in &mut groups {
        g.versions.sort_by_key(|v| version_rank(v, settings));
        let best = &g.best().best().parsed;
        let title = best.display_title.clone();
        // Unlicensed and pirate titles sort after licensed ones with the same score.
        let penalty = best.flags.unlicensed || !best.flags.is_clean();
        g.title = title;
        if penalty {
            g.score -= 0.1;
        }
    }
    groups.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.platform.name().cmp(b.platform.name()))
    });

    if !settings.group_versions {
        // One row for each version, in the same order.
        groups = groups
            .into_iter()
            .flat_map(|g| {
                let (title, platform, score) = (g.title, g.platform, g.score);
                g.versions.into_iter().map(move |v| GameGroup {
                    title: title.clone(),
                    platform,
                    score,
                    versions: vec![v],
                })
            })
            .collect();
    }
    groups
}

/// The name without its disc tag, so that all discs of a release are equal.
fn release_key(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let mut out = String::new();
    let mut rest = lower.as_str();
    while let Some(start) = rest.find("(dis") {
        out.push_str(&rest[..start]);
        rest = match rest[start..].find(')') {
            Some(end) => &rest[start + end + 1..],
            None => "",
        };
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn same_file(
    a: &RomEntry,
    a_key: &OnceCell<String>,
    b: &RomEntry,
    b_key: &OnceCell<String>,
) -> bool {
    if a.platform != b.platform {
        return false;
    }
    if a.hashes.same_file(&b.hashes) {
        return true;
    }
    match (&a.file_name, &b.file_name, a.size, b.size) {
        (Some(fa), Some(fb), Some(sa), Some(sb)) => fa.eq_ignore_ascii_case(fb) && sa == sb,
        // A site without file names (Vimm's Lair): the same game, regions,
        // revision, disc and status on two different sites.
        _ => {
            a.source != b.source
                && a_key.get_or_init(|| match_key(&a.parsed.title))
                    == b_key.get_or_init(|| match_key(&b.parsed.title))
                && same_regions(&a.parsed.regions, &b.parsed.regions)
                && a.parsed.revision == b.parsed.revision
                && a.parsed.disc == b.parsed.disc
                && a.parsed.flags == b.parsed.flags
        }
    }
}

/// The same regions in any order: Vimm's Lair writes "Australia, Europe"
/// where No-Intro and Redump write "Europe, Australia".
fn same_regions(a: &[Region], b: &[Region]) -> bool {
    a.len() == b.len() && a.iter().all(|r| b.contains(r))
}

fn version_rank(
    v: &Version,
    settings: &Settings,
) -> (bool, usize, bool, bool, std::cmp::Reverse<u32>, usize, u8) {
    let e = v.best();
    let f = &e.parsed.flags;
    (
        // A version that ROMFetcher can download itself comes first. A
        // version in the user's region that needs a login or a human check
        // in the browser comes after it.
        !v.can_download(),
        settings.region_rank(&e.parsed.regions),
        !f.is_clean() || f.unlicensed,
        f.translation,
        // The latest revision is usually the best fixed one.
        std::cmp::Reverse(e.parsed.revision),
        // Fewer extra tags: the plain release before special editions.
        e.parsed.extra_tags.len(),
        e.source.priority(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Hashes;
    use crate::naming::parse_name;

    fn entry(source: SourceId, name: &str, crc: Option<&str>) -> RomEntry {
        RomEntry {
            source,
            platform: Platform("snes"),
            name: name.into(),
            file_name: Some(format!("{name}.zip")),
            parsed: parse_name(name),
            size: Some(100),
            hashes: Hashes {
                crc32: crc.map(str::to_string),
                ..Hashes::default()
            },
            page_url: String::new(),
            fetch: Fetch::Direct { url: String::new() },
            collection: None,
        }
    }

    #[test]
    fn merges_identical_files_and_groups_regions() {
        let rows = vec![
            entry(
                SourceId::InternetArchive,
                "Super Mario World (Japan)",
                Some("1"),
            ),
            entry(
                SourceId::InternetArchive,
                "Super Mario World (USA)",
                Some("2"),
            ),
            entry(SourceId::PlanetEmu, "Super Mario World (USA)", Some("2")),
            entry(
                SourceId::InternetArchive,
                "Super Mario World (Europe) (Rev 1)",
                Some("3"),
            ),
            entry(
                SourceId::InternetArchive,
                "Super Mario World (USA) (Beta)",
                Some("4"),
            ),
        ];
        let groups = group_results("super mario world", rows, &Settings::default());
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        // The beta is hidden by default; the USA file has two mirrors.
        assert_eq!(g.versions.len(), 3);
        assert_eq!(g.best().regions(), &[Region::Usa]);
        assert_eq!(g.best().parts[0].mirrors.len(), 2);
        assert_eq!(g.best().label(), "USA");
    }

    #[test]
    fn missing_names_use_the_matching_part_after_other_parts_and_mirrors() {
        let mut rows = Vec::new();
        for title in ["River Run (USA)", "Sky Track (USA)", "Forest Trail (USA)"] {
            rows.push(entry(SourceId::InternetArchive, title, None));
        }
        for title in ["Sky Track (USA)", "Forest Trail (USA)", "River Run (USA)"] {
            let mut other = entry(SourceId::Vimm, title, None);
            other.file_name = None;
            rows.push(other);
        }
        let groups = group_results("", rows, &Settings::default());
        assert_eq!(groups.len(), 3);
        for group in groups {
            let mirrors = &group.best().parts[0].mirrors;
            assert_eq!(mirrors.len(), 2);
            assert_eq!(mirrors[0].name, mirrors[1].name);
        }
    }

    #[test]
    fn cleans_titles_across_sites() {
        let mut vimm = entry(
            SourceId::Vimm,
            "Legend of Zelda, The: A Link to the Past",
            None,
        );
        vimm.parsed.regions = vec![Region::Usa];
        vimm.file_name = None;
        let rows = vec![
            entry(
                SourceId::InternetArchive,
                "Legend of Zelda, The - A Link to the Past (USA)",
                Some("1"),
            ),
            vimm,
        ];
        let groups = group_results("zelda", rows, &Settings::default());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].title, "The Legend of Zelda: A Link to the Past");
        assert_eq!(
            groups[0].sources(),
            vec![SourceId::InternetArchive, SourceId::Vimm]
        );
    }

    #[test]
    fn joins_discs_into_one_version() {
        let rows = vec![
            entry(
                SourceId::InternetArchive,
                "Final Fantasy VII (USA) (Disc 2)",
                Some("2"),
            ),
            entry(
                SourceId::InternetArchive,
                "Final Fantasy VII (USA) (Disc 1)",
                Some("1"),
            ),
            entry(
                SourceId::InternetArchive,
                "Final Fantasy VII (USA) (Disc 3)",
                Some("3"),
            ),
            entry(
                SourceId::InternetArchive,
                "Final Fantasy VII (Japan) (Disc 1)",
                Some("4"),
            ),
        ];
        let groups = group_results("ff7", rows, &Settings::default());
        assert_eq!(groups.len(), 1);
        let best = groups[0].best();
        assert_eq!(best.parts.len(), 3);
        assert_eq!(best.parts[0].disc, Some(1));
        assert_eq!(best.label(), "USA · 3 discs");
        assert_eq!(groups[0].versions.len(), 2);
    }

    #[test]
    fn region_priority_changes_the_best_version() {
        let rows = vec![
            entry(SourceId::InternetArchive, "Tetris (Japan)", Some("1")),
            entry(SourceId::InternetArchive, "Tetris (Europe)", Some("2")),
        ];
        let settings = Settings {
            region_priority: vec![Region::Japan],
            ..Settings::default()
        };
        let groups = group_results("tetris", rows, &settings);
        assert_eq!(groups[0].best().regions(), &[Region::Japan]);
    }

    #[test]
    fn regions_in_a_different_order_are_one_version() {
        let mut vimm = entry(SourceId::Vimm, "Final Fantasy VI", None);
        vimm.parsed.regions = vec![Region::Australia, Region::Europe];
        vimm.file_name = None;
        let rows = vec![
            entry(
                SourceId::InternetArchive,
                "Final Fantasy VI (Europe, Australia)",
                Some("1"),
            ),
            vimm,
        ];
        let groups = group_results("final fantasy vi", rows, &Settings::default());
        assert_eq!(groups[0].versions.len(), 1);
        assert_eq!(groups[0].best().parts[0].mirrors.len(), 2);
    }

    #[test]
    fn a_version_that_downloads_comes_before_the_preferred_region() {
        // The European file needs an archive.org login. The USA file
        // downloads directly, so it comes first.
        let mut europe = entry(
            SourceId::InternetArchive,
            "Final Fantasy VI (Europe, Australia)",
            Some("1"),
        );
        europe.fetch = Fetch::Browser {
            reason: "login".into(),
        };
        let rows = vec![
            europe,
            entry(
                SourceId::InternetArchive,
                "Final Fantasy VI (USA)",
                Some("2"),
            ),
        ];
        let settings = Settings {
            region_priority: vec![Region::Europe],
            ..Settings::default()
        };
        let groups = group_results("final fantasy vi", rows, &settings);
        assert_eq!(groups[0].best().regions(), &[Region::Usa]);
        assert_eq!(groups[0].versions.len(), 2);
    }

    #[test]
    fn ungrouped_mode_gives_one_row_per_version() {
        let rows = vec![
            entry(SourceId::InternetArchive, "Tetris (Japan)", Some("1")),
            entry(SourceId::InternetArchive, "Tetris (Europe)", Some("2")),
        ];
        let settings = Settings {
            group_versions: false,
            ..Settings::default()
        };
        assert_eq!(group_results("tetris", rows, &settings).len(), 2);
    }
}
