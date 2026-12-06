//! Torrent search through a Prowlarr server.
//!
//! Prowlarr searches many torrent sites (indexers) with one API call and
//! handles Cloudflare checks with FlareSolverr. Torrent titles are not clean
//! No-Intro names, so ROMFetcher shows torrents in their own list: it cleans
//! each title, finds the platform, marks packs (full sets) and merges equal
//! torrents from different indexers.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use crate::naming::{Region, match_key};
use crate::platform::Platform;
use crate::search::Query;
use crate::settings::ProwlarrSettings;

/// Newznab categories: Console (1000) and PC games (4050).
pub const CATEGORIES: &[u32] = &[1000, 4050];

/// The longest time that a search waits for one torrent site.
pub const SITE_WAIT: Duration = Duration::from_secs(12);

/// One torrent, merged across indexers.
#[derive(Clone, Debug, Serialize)]
pub struct TorrentHit {
    /// The cleaned title, for display and matching.
    pub title: String,
    /// The title as the indexer gives it.
    pub raw_title: String,
    pub platform: Platform,
    pub regions: Vec<Region>,
    pub size: Option<u64>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub indexers: Vec<String>,
    /// A full set or collection of many games.
    pub pack: bool,
    pub score: f32,
    pub published: Option<String>,
    pub info_url: Option<String>,
    #[serde(skip)]
    pub link: TorrentLink,
}

/// How to get the torrent. Kept out of JSON output: Prowlarr download URLs
/// can carry the API key.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TorrentLink {
    pub magnet: Option<String>,
    /// A Prowlarr download URL without the `apikey` parameter.
    pub download_url: Option<String>,
    pub info_hash: Option<String>,
    pub guid: String,
    pub indexer_id: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    title: String,
    #[serde(default)]
    guid: String,
    #[serde(default)]
    indexer: String,
    #[serde(default)]
    indexer_id: i64,
    size: Option<u64>,
    seeders: Option<u32>,
    leechers: Option<u32>,
    download_url: Option<String>,
    magnet_url: Option<String>,
    info_hash: Option<String>,
    info_url: Option<String>,
    publish_date: Option<String>,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    categories: Vec<Category>,
}

#[derive(Debug, Deserialize)]
struct Category {
    id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexerInfo {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub enable: bool,
    #[serde(default)]
    pub protocol: String,
}

pub struct Prowlarr {
    base: String,
    key: String,
    client: reqwest::blocking::Client,
}

impl Prowlarr {
    pub fn new(settings: &ProwlarrSettings) -> Option<Prowlarr> {
        settings.configured().then(|| Prowlarr {
            base: settings.url.trim().trim_end_matches('/').to_string(),
            key: settings.api_key.trim().to_string(),
            client: reqwest::blocking::Client::builder()
                .user_agent(crate::http::USER_AGENT)
                .connect_timeout(Duration::from_secs(10))
                // Prowlarr waits for its slowest indexer.
                .timeout(Duration::from_secs(90))
                .build()
                .expect("the HTTP client settings are valid"),
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    fn get(&self, path: &str) -> reqwest::blocking::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .header("X-Api-Key", &self.key)
    }

    /// Prowlarr's version, or an error when it does not answer.
    pub fn status(&self) -> anyhow::Result<String> {
        let v: serde_json::Value = self
            .get("/api/v1/system/status")
            .timeout(Duration::from_secs(10))
            .send()?
            .error_for_status()?
            .json()?;
        Ok(v["version"].as_str().unwrap_or("?").to_string())
    }

    pub fn indexers(&self) -> anyhow::Result<Vec<IndexerInfo>> {
        Ok(self
            .get("/api/v1/indexer")
            .send()?
            .error_for_status()?
            .json()?)
    }

    /// Search torrent indexers for console and PC games.
    pub fn search(
        &self,
        query: &str,
        indexers: &[u32],
        min_seeders: u32,
    ) -> anyhow::Result<Vec<TorrentHit>> {
        // Torrent names use the site's own words: also search one other
        // form of the query ("final fantasy x" for "final fantasy 10").
        let variants: Vec<String> = crate::search::query_variants(query)
            .into_iter()
            .take(2)
            .collect();
        // Prowlarr answers a search only when its slowest site answers. So
        // each site gets its own search, and a site that is slower than
        // SITE_WAIT is left out of this search.
        let ids: Vec<u32> = if indexers.is_empty() {
            self.indexers()
                .map(|list| {
                    list.into_iter()
                        .filter(|i| i.enable && i.protocol == "torrent")
                        .filter_map(|i| u32::try_from(i.id).ok())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            indexers.to_vec()
        };
        let sites: Vec<Option<u32>> = if ids.is_empty() {
            vec![None]
        } else {
            ids.into_iter().map(Some).collect()
        };
        let answers: Vec<anyhow::Result<Vec<Release>>> = std::thread::scope(|scope| {
            let runs: Vec<_> = variants
                .iter()
                .flat_map(|v| sites.iter().map(move |site| (v, *site)))
                .map(|(v, site)| {
                    scope.spawn(move || {
                        let one: Vec<u32> = site.into_iter().collect();
                        self.search_once(v, &one, SITE_WAIT)
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        // Sites that are slow or fail are left out. The search fails only
        // when no site answered.
        let mut releases = Vec::new();
        let mut first_error = None;
        let mut answered = false;
        for answer in answers {
            match answer {
                Ok(r) => {
                    answered = true;
                    releases.extend(r);
                }
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        if !answered && let Some(e) = first_error {
            let timed_out = e.chain().any(|c| {
                c.downcast_ref::<reqwest::Error>()
                    .is_some_and(|r| r.is_timeout())
            });
            if timed_out {
                anyhow::bail!(
                    "no torrent site answered in {} seconds",
                    SITE_WAIT.as_secs()
                );
            }
            return Err(e);
        }
        let q = Query::new(query);
        let hits = releases
            .into_iter()
            .filter(|r| r.protocol.is_empty() || r.protocol == "torrent")
            .filter(|r| r.seeders.is_none_or(|s| s >= min_seeders))
            .filter_map(|r| to_hit(r, &self.key, &q))
            .collect();
        Ok(merge(hits))
    }

    fn search_once(
        &self,
        query: &str,
        indexers: &[u32],
        wait: Duration,
    ) -> anyhow::Result<Vec<Release>> {
        let mut params: Vec<(&str, String)> = vec![
            ("query", query.to_string()),
            ("type", "search".into()),
            ("limit", "100".into()),
        ];
        params.extend(CATEGORIES.iter().map(|c| ("categories", c.to_string())));
        params.extend(indexers.iter().map(|i| ("indexerIds", i.to_string())));
        self.get("/api/v1/search")
            .query(&params)
            .timeout(wait)
            .send()
            .context("Prowlarr did not answer")?
            .error_for_status()
            .context("Prowlarr refused the search (check the URL and API key)")?
            .json()
            .context("Prowlarr gave an answer that is not a result list")
    }

    /// Ask Prowlarr to send a result to its own download client.
    pub fn grab(&self, link: &TorrentLink) -> anyhow::Result<()> {
        self.client
            .post(format!("{}/api/v1/search", self.base))
            .header("X-Api-Key", &self.key)
            .json(&serde_json::json!({ "guid": link.guid, "indexerId": link.indexer_id }))
            .send()?
            .error_for_status()
            .context("Prowlarr could not send the torrent to its download client")?;
        Ok(())
    }

    /// Get a torrent: a magnet link, or the bytes of a .torrent file.
    pub fn resolve(&self, link: &TorrentLink) -> anyhow::Result<Resolved> {
        resolve(link, Some(self))
    }
}

/// Get a torrent: a magnet link, or the bytes of a .torrent file. Prowlarr
/// download URLs need the Prowlarr client for the API key.
pub fn resolve(link: &TorrentLink, prowlarr: Option<&Prowlarr>) -> anyhow::Result<Resolved> {
    {
        if let Some(m) = &link.magnet {
            return Ok(Resolved::Magnet(m.clone()));
        }
        let url = link
            .download_url
            .as_deref()
            .context("the result has no magnet link and no download URL")?;
        // Prowlarr answers with a redirect to a magnet link for some sites.
        let client = reqwest::blocking::Client::builder()
            .user_agent(crate::http::USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .build()?;
        let mut url = url.to_string();
        for _ in 0..5 {
            let mut req = client.get(&url);
            if let Some(p) = prowlarr
                && url.starts_with(&p.base)
            {
                req = req.header("X-Api-Key", &p.key);
            }
            let resp = req.send()?;
            if resp.status().is_redirection() {
                let next = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .context("a redirect without a location")?
                    .to_string();
                if next.starts_with("magnet:") {
                    return Ok(Resolved::Magnet(next));
                }
                url = next;
                continue;
            }
            let bytes = resp.error_for_status()?.bytes()?.to_vec();
            if bytes.first() != Some(&b'd') {
                anyhow::bail!("the indexer did not give a .torrent file");
            }
            return Ok(Resolved::File(bytes));
        }
        anyhow::bail!("too many redirects for the torrent download")
    }
}

impl TorrentLink {
    /// A link from a magnet link or a .torrent URL that the user gives.
    pub fn from_user(text: &str) -> TorrentLink {
        let text = text.trim();
        if text.starts_with("magnet:") {
            TorrentLink {
                magnet: Some(text.to_string()),
                info_hash: magnet_hash(text).map(|h| h.to_ascii_lowercase()),
                ..Default::default()
            }
        } else {
            TorrentLink {
                download_url: Some(text.to_string()),
                ..Default::default()
            }
        }
    }
}

pub enum Resolved {
    Magnet(String),
    File(Vec<u8>),
}

fn to_hit(r: Release, key: &str, query: &Query) -> Option<TorrentHit> {
    let title = clean_torrent_title(&r.title);
    // The cleaned title drops words such as "No-Intro" or "ROMs", which a
    // pack search uses; the raw title then gives the match.
    let raw_words = r.title.replace(['.', '_', '[', ']', '(', ')'], " ");
    let score = match (query.score(&title), query.score(&raw_words)) {
        (Some(a), Some(b)) => a.max(b * 0.9),
        (a, b) => a.or(b.map(|b| b * 0.9))?,
    };
    let platform = torrent_platform(&r.title, &r.categories);
    let pack = is_pack(&r.title);
    let regions = torrent_regions(&r.title);
    let magnet = r
        .magnet_url
        .filter(|m| m.starts_with("magnet:"))
        .or_else(|| {
            r.download_url
                .as_deref()
                .filter(|u| u.starts_with("magnet:"))
                .map(str::to_string)
        });
    let download_url = r
        .download_url
        .filter(|u| !u.starts_with("magnet:"))
        .map(|u| strip_api_key(&u, key));
    let info_hash = r
        .info_hash
        .or_else(|| magnet.as_deref().and_then(magnet_hash))
        .map(|h| h.to_ascii_lowercase());
    Some(TorrentHit {
        title,
        raw_title: r.title,
        platform,
        regions,
        size: r.size,
        seeders: r.seeders,
        leechers: r.leechers,
        indexers: vec![r.indexer],
        pack,
        score,
        published: r.publish_date,
        info_url: r.info_url,
        link: TorrentLink {
            magnet,
            download_url,
            info_hash,
            guid: r.guid,
            indexer_id: r.indexer_id,
        },
    })
}

/// Merge equal torrents (same info hash, or same title and size) from
/// different indexers, then sort: best title match, then most seeders.
fn merge(hits: Vec<TorrentHit>) -> Vec<TorrentHit> {
    let mut out: Vec<TorrentHit> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for hit in hits {
        let size_key = hit.size.map(|s| s / 1_000_000).unwrap_or(0);
        let keys = [
            hit.link.info_hash.clone().map(|h| format!("h:{h}")),
            Some(format!("t:{}:{size_key}", match_key(&hit.title))),
        ];
        let found = keys.iter().flatten().find_map(|k| index.get(k).copied());
        match found {
            Some(i) => {
                let o = &mut out[i];
                for name in hit.indexers {
                    if !o.indexers.contains(&name) {
                        o.indexers.push(name);
                    }
                }
                if hit.seeders > o.seeders {
                    o.seeders = hit.seeders;
                    o.leechers = hit.leechers;
                }
                if o.link.magnet.is_none() {
                    o.link.magnet = hit.link.magnet;
                }
                if o.link.info_hash.is_none() {
                    o.link.info_hash = hit.link.info_hash;
                }
                if o.platform == Platform::UNKNOWN {
                    o.platform = hit.platform;
                }
                for k in keys.into_iter().flatten() {
                    index.entry(k).or_insert(i);
                }
            }
            None => {
                for k in keys.into_iter().flatten() {
                    index.insert(k, out.len());
                }
                out.push(hit);
            }
        }
    }
    out.sort_by(|a, b| {
        let bucket = |s: f32| (s * 5.0).round() as i64;
        bucket(b.score)
            .cmp(&bucket(a.score))
            .then(b.seeders.unwrap_or(0).cmp(&a.seeders.unwrap_or(0)))
    });
    out
}

fn strip_api_key(url: &str, key: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) => {
            let kept: Vec<(String, String)> = u
                .query_pairs()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("apikey"))
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if kept.is_empty() {
                u.set_query(None);
            } else {
                u.query_pairs_mut().clear().extend_pairs(kept);
            }
            u.to_string()
        }
        Err(_) => url.replace(key, ""),
    }
}

fn magnet_hash(magnet: &str) -> Option<String> {
    let start = magnet.find("urn:btih:")? + "urn:btih:".len();
    let hash: String = magnet[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    (hash.len() == 40 || hash.len() == 32).then_some(hash)
}

/// Words in torrent titles that are not part of the game title.
const NOISE: &[&str] = &[
    "rom",
    "roms",
    "iso",
    "isos",
    "nsp",
    "nsz",
    "xci",
    "wbfs",
    "rvz",
    "wux",
    "wua",
    "cia",
    "3ds",
    "nds",
    "gba",
    "gbc",
    "nes",
    "snes",
    "n64",
    "z64",
    "v64",
    "psp",
    "ps1",
    "ps2",
    "ps3",
    "psx",
    "ps4",
    "cso",
    "chd",
    "pkg",
    "repack",
    "multi",
    "eng",
    "english",
    "ntsc",
    "pal",
    "usa",
    "eur",
    "jpn",
    "europe",
    "japan",
    "decrypted",
    "emu",
    "emulator",
    "for",
    "pc",
    "7z",
    "zip",
    "rar",
    "switch",
    "nsw",
    "wii",
    "wiiu",
    "gc",
    "ngc",
    "xbox",
    "x360",
    "xbla",
    "dlc",
    "update",
    "fitgirl",
    "dodi",
    "elamigos",
    "kaos",
    "goldberg",
    "cemu",
    "yuzu",
    "ryujinx",
];

/// Turn `Super.Mario.3D.World.USA.WiiU-PoWeRUp` into `Super Mario 3D World`.
pub fn clean_torrent_title(raw: &str) -> String {
    let mut text = raw.to_string();
    // Scene names use dots or underscores for spaces.
    if !text.contains(' ') {
        text = text.replace(['.', '_'], " ");
    }
    // A release group at the end: "-PoWeRUp", "-KaOs".
    if let Some(i) = text.rfind('-') {
        let tail = &text[i + 1..];
        if !tail.is_empty()
            && !tail.contains(' ')
            && tail.chars().any(|c| c.is_ascii_alphabetic())
            && text[..i].ends_with(|c: char| c != ' ')
            && tail.len() <= 12
        {
            text.truncate(i);
        }
    }
    // Remove bracketed tags and version numbers.
    let mut out = String::new();
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let words: Vec<&str> = out
        .split(|c: char| c.is_whitespace() || c == '+' || c == '|' || c == '/')
        .filter(|w| !w.is_empty())
        .collect();
    // Stop at the first noise word after the title starts, so that
    // "Goldeneye 007 N64 ROM USA" gives "Goldeneye 007".
    let mut kept: Vec<&str> = Vec::new();
    for w in words {
        let lower = w
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_lowercase();
        let noise = NOISE.contains(&lower.as_str())
            || lower.starts_with("multi") && lower[5..].chars().all(|c| c.is_ascii_digit())
            || (lower.starts_with('v')
                && lower[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
                && lower.len() > 1);
        if noise {
            if !kept.is_empty() {
                break;
            }
            continue;
        }
        if lower.is_empty() && kept.is_empty() {
            continue;
        }
        kept.push(w);
    }
    let title = kept.join(" ");
    let title = title.trim_matches(|c: char| c == '-' || c == ':' || c.is_whitespace());
    if title.is_empty() {
        raw.trim().to_string()
    } else {
        title.to_string()
    }
}

fn torrent_regions(raw: &str) -> Vec<Region> {
    let mut out = Vec::new();
    for w in raw.split(|c: char| !c.is_ascii_alphanumeric()) {
        let lower = w.to_ascii_lowercase();
        // Short codes such as "e" or "us" are too common as words.
        if lower.len() < 3 {
            continue;
        }
        if let Some(r) = Region::parse(&lower)
            && !out.contains(&r)
        {
            out.push(r);
        }
    }
    out
}

/// The platform from the Newznab category, then from the title.
pub fn torrent_platform(raw: &str, categories: &[impl CategoryId]) -> Platform {
    for c in categories {
        let p = match c.id() {
            1010 => "nds",
            1020 => "psp",
            1030 | 1060 => "wii",
            1040 => "xbox",
            1050 | 1070 => "x360",
            1080 => "ps3",
            1110 => "3ds",
            1120 => "vita",
            1130 => "wiiu",
            _ => continue,
        };
        // A title that names another platform wins over a broad category.
        let from_title = title_platform(raw);
        return if from_title != Platform::UNKNOWN {
            from_title
        } else {
            Platform(p)
        };
    }
    title_platform(raw)
}

pub trait CategoryId {
    fn id(&self) -> u32;
}

impl CategoryId for Category {
    fn id(&self) -> u32 {
        self.id
    }
}

impl CategoryId for u32 {
    fn id(&self) -> u32 {
        *self
    }
}

fn title_platform(raw: &str) -> Platform {
    let lower = raw.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    // File formats and short tags that name one platform.
    for w in &words {
        let id = match *w {
            "nsp" | "nsz" | "xci" | "nsw" => "switch",
            "wbfs" | "rvz" => "wii",
            "wux" | "wua" | "wiiu" => "wiiu",
            "cia" => "3ds",
            "nds" => "nds",
            "z64" | "v64" | "n64" => "n64",
            "gba" => "gba",
            "gbc" => "gbc",
            "snes" | "sfc" => "snes",
            "nes" | "famicom" => "nes",
            "psx" | "ps1" => "ps1",
            "ps2" => "ps2",
            "ps3" => "ps3",
            "psp" => "psp",
            "x360" | "xbox360" => "x360",
            "ngc" | "gamecube" => "gc",
            "dreamcast" => "dc",
            "genesis" | "megadrive" => "md",
            _ => continue,
        };
        return Platform(id);
    }
    Platform::from_label(raw)
}

fn is_pack(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);
    has("roms")
        || has("romset")
        || has("collection")
        || has("pack")
        || has("no-intro")
        || has("nointro")
        || has("redump")
        || has("1g1r")
        || has("fullset")
        || has("isos")
        || (has("complete") && has("set"))
        || has("fgc")
        || lower.contains("games collection")
        || words.iter().any(|w| {
            // Number ranges such as "0001-6308".
            w.split_once('-').is_some_and(|(a, b)| {
                a.len() >= 3
                    && b.len() >= 3
                    && a.chars().all(|c| c.is_ascii_digit())
                    && b.chars().all(|c| c.is_ascii_digit())
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_torrent_titles() {
        assert_eq!(
            clean_torrent_title("Super.Mario.3D.World.USA.WiiU-PoWeRUp"),
            "Super Mario 3D World"
        );
        assert_eq!(clean_torrent_title("Goldeneye 007 N64"), "Goldeneye 007");
        assert_eq!(
            clean_torrent_title("FGC: Nintendo 64 ROMs - No-Intro 2012-01-13"),
            "FGC: Nintendo 64"
        );
        assert_eq!(
            clean_torrent_title("[SWITCH] Super Mario 3D World + Bowser’s Fury [XCI]"),
            "Super Mario 3D World Bowser’s Fury"
        );
        assert_eq!(
            clean_torrent_title("Super Mario Odyssey (World) [0100000000010000].xci"),
            "Super Mario Odyssey"
        );
    }

    #[test]
    fn finds_platforms_and_packs() {
        assert_eq!(torrent_platform("Goldeneye 007 N64", &[4050u32]).0, "n64");
        assert_eq!(
            torrent_platform("[SWITCH] Super Mario 3D World [XCI]", &[1090u32]).0,
            "switch"
        );
        assert_eq!(
            torrent_platform("Super Mario 3D World USA WiiU PoWeRUp-7z", &[1030u32]).0,
            "wiiu"
        );
        assert_eq!(
            torrent_platform(
                "FGC: Nintendo Game Boy ROMs - No-Intro 2012-01-13",
                &[1090u32]
            )
            .0,
            "gb"
        );
        assert!(is_pack("FGC: Nintendo Game Boy ROMs - No-Intro 2012-01-13"));
        assert!(is_pack(
            "No-Intro Nintendo DS Decrypted ROMs 0001-6308 + x001-x193"
        ));
        assert!(!is_pack("Goldeneye 007 N64"));
    }

    #[test]
    fn removes_the_api_key() {
        assert_eq!(
            strip_api_key("http://h:9696/1/download?apikey=SECRET&link=abc", "SECRET"),
            "http://h:9696/1/download?link=abc"
        );
    }
}
