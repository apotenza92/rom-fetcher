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
pub const SITE_WAIT: Duration = Duration::from_secs(20);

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

/// The result of a torrent search.
pub struct TorrentSearch {
    pub hits: Vec<TorrentHit>,
    /// The sites that did not answer in time or failed.
    pub missed: Vec<String>,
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
        self.search_report(query, indexers, min_seeders)
            .map(|r| r.hits)
    }

    /// Search, and also tell which sites did not answer in time.
    pub fn search_report(
        &self,
        query: &str,
        indexers: &[u32],
        min_seeders: u32,
    ) -> anyhow::Result<TorrentSearch> {
        // Torrent names use the site's own words: also search one other
        // form of the query ("final fantasy x" for "final fantasy 10").
        let variants: Vec<String> = crate::search::query_variants(query)
            .into_iter()
            .take(2)
            .collect();
        // Prowlarr answers a search only when its slowest site answers. So
        // each site gets its own search, and a site that is slower than
        // SITE_WAIT is left out of this search.
        let list = self.indexers().unwrap_or_default();
        let ids: Vec<u32> = if indexers.is_empty() {
            list.iter()
                .filter(|i| i.enable && i.protocol == "torrent")
                .filter_map(|i| u32::try_from(i.id).ok())
                .collect()
        } else {
            indexers.to_vec()
        };
        let name_of = |id: u32| {
            list.iter()
                .find(|i| i.id == i64::from(id))
                .map_or_else(|| format!("site {id}"), |i| i.name.clone())
        };
        let sites: Vec<Option<u32>> = if ids.is_empty() {
            vec![None]
        } else {
            ids.into_iter().map(Some).collect()
        };
        let answers: Vec<(Option<u32>, anyhow::Result<Vec<Release>>)> =
            std::thread::scope(|scope| {
                let runs: Vec<_> = variants
                    .iter()
                    .flat_map(|v| sites.iter().map(move |site| (v, *site)))
                    .map(|(v, site)| {
                        let run = scope.spawn(move || {
                            let one: Vec<u32> = site.into_iter().collect();
                            self.search_once(v, &one, SITE_WAIT)
                        });
                        (site, run)
                    })
                    .collect();
                runs.into_iter()
                    .map(|(site, r)| (site, r.join().unwrap()))
                    .collect()
            });
        // Sites that are slow or fail are left out. The search fails only
        // when no site answered.
        let mut releases = Vec::new();
        let mut first_error = None;
        let mut answered = false;
        let mut ok_sites: Vec<Option<u32>> = Vec::new();
        let mut failed_sites: Vec<Option<u32>> = Vec::new();
        for (site, answer) in answers {
            match answer {
                Ok(r) => {
                    answered = true;
                    ok_sites.push(site);
                    releases.extend(r);
                }
                Err(e) => {
                    failed_sites.push(site);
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
        // A site is missed when no form of the query got an answer from it.
        let mut missed: Vec<String> = failed_sites
            .into_iter()
            .flatten()
            .filter(|id| !ok_sites.contains(&Some(*id)))
            .map(name_of)
            .collect();
        missed.sort();
        missed.dedup();
        let q = Query::new(query);
        let hits = releases
            .into_iter()
            .filter(|r| r.protocol.is_empty() || r.protocol == "torrent")
            .filter(|r| r.seeders.is_none_or(|s| s >= min_seeders))
            .filter_map(|r| to_hit(r, &self.key, &q))
            .collect();
        Ok(TorrentSearch {
            hits: merge(hits),
            missed,
        })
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
    if let Some(m) = &link.magnet {
        return Ok(Resolved::Magnet(m.clone()));
    }
    let from_hash = link
        .info_hash
        .as_deref()
        .map(|h| Resolved::Magnet(magnet_from_hash(h)));
    let Some(url) = link.download_url.as_deref() else {
        return from_hash
            .context("the result has no magnet link, no download URL and no info hash");
    };
    match fetch_link(url, prowlarr) {
        Ok(r) => Ok(r),
        // The site did not give the torrent. The info hash still makes a
        // magnet link.
        Err(e) => from_hash.ok_or(e),
    }
}

/// A magnet link for a result: the site's own magnet link, or one made from
/// the info hash of its .torrent file.
pub fn magnet_link(link: &TorrentLink, prowlarr: Option<&Prowlarr>) -> anyhow::Result<String> {
    match resolve(link, prowlarr)? {
        Resolved::Magnet(m) => Ok(m),
        Resolved::File(bytes) => {
            let hash = info_hash(&bytes).context("the .torrent file has no info section")?;
            Ok(magnet_from_hash(&hash))
        }
    }
}

/// The info hash of a .torrent file: the SHA-1 of its bencoded `info` value.
pub fn info_hash(torrent: &[u8]) -> Option<String> {
    use sha1::Digest as _;
    let (start, end) = info_span(torrent)?;
    let digest = sha1::Sha1::digest(&torrent[start..end]);
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// The byte range of the `info` value in the top-level bencoded dictionary.
fn info_span(data: &[u8]) -> Option<(usize, usize)> {
    if data.first() != Some(&b'd') {
        return None;
    }
    let mut i = 1;
    while data.get(i) != Some(&b'e') {
        let key_end = skip_value(data, i)?;
        let key = data.get(i..key_end)?;
        let value_end = skip_value(data, key_end)?;
        if key == b"4:info" {
            return Some((key_end, value_end));
        }
        i = value_end;
    }
    None
}

/// The end of the bencoded value that starts at `i`.
fn skip_value(data: &[u8], i: usize) -> Option<usize> {
    match *data.get(i)? {
        b'i' => Some(i + data.get(i..)?.iter().position(|&b| b == b'e')? + 1),
        b'l' | b'd' => {
            let mut j = i + 1;
            while *data.get(j)? != b'e' {
                j = skip_value(data, j)?;
            }
            Some(j + 1)
        }
        b'0'..=b'9' => {
            let colon = i + data.get(i..)?.iter().position(|&b| b == b':')?;
            let len: usize = std::str::from_utf8(data.get(i..colon)?)
                .ok()?
                .parse()
                .ok()?;
            let end = colon + 1 + len;
            (end <= data.len()).then_some(end)
        }
        _ => None,
    }
}

/// Follow a download URL to a magnet link or a .torrent file.
fn fetch_link(url: &str, prowlarr: Option<&Prowlarr>) -> anyhow::Result<Resolved> {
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

fn to_hit(mut r: Release, key: &str, query: &Query) -> Option<TorrentHit> {
    if let Some(full) = r
        .info_url
        .as_deref()
        .and_then(|url| full_title(&r.title, url))
    {
        r.title = full;
    }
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
    let is_magnet = |u: &&String| u.starts_with("magnet:");
    let magnet = r
        .magnet_url
        .as_ref()
        .filter(is_magnet)
        .or(r.download_url.as_ref().filter(is_magnet))
        .cloned();
    // Prowlarr can give the magnet link as its own URL, which redirects to
    // the magnet link. `resolve` follows it.
    let download_url = r
        .download_url
        .iter()
        .chain(r.magnet_url.iter())
        .find(|u| !u.starts_with("magnet:") && !u.is_empty())
        .map(|u| strip_api_key(u, key));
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
        let hash_key = hit.link.info_hash.clone().map(|h| format!("h:{h}"));
        let title_key = format!("t:{}:{size_key}", match_key(&hit.title));
        // Two torrents with different info hashes are different torrents,
        // also when their titles and sizes are equal. The title and size
        // merge a torrent only when one of the two has no info hash.
        let found = hash_key
            .as_ref()
            .and_then(|k| index.get(k).copied())
            .or_else(|| {
                index
                    .get(&title_key)
                    .copied()
                    .filter(|&i| out[i].link.info_hash.is_none() || hit.link.info_hash.is_none())
            });
        let keys = [hash_key, Some(title_key)];
        match found {
            Some(i) => {
                let o = &mut out[i];
                for name in hit.indexers {
                    if !o.indexers.contains(&name) {
                        o.indexers.push(name);
                    }
                }
                // Show the numbers and the page of one site, so that the
                // page shows the same numbers.
                if hit.seeders > o.seeders {
                    o.seeders = hit.seeders;
                    o.leechers = hit.leechers;
                    if hit.info_url.is_some() {
                        o.info_url = hit.info_url;
                    }
                }
                // Some sites give no date, and Prowlarr then gives the search
                // time. The oldest date is the best guess.
                if let Some(date) = hit.published
                    && o.published.as_ref().is_none_or(|d| date < *d)
                {
                    o.published = Some(date);
                }
                if o.link.magnet.is_none() {
                    o.link.magnet = hit.link.magnet;
                }
                if o.link.download_url.is_none() {
                    o.link.download_url = hit.link.download_url;
                    o.link.guid = hit.link.guid;
                    o.link.indexer_id = hit.link.indexer_id;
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

/// Some sites cut long titles ("... (CUSA03173) P..."). The page URL often
/// holds the full name; this adds its missing words to the title.
fn full_title(title: &str, info_url: &str) -> Option<String> {
    let cut = title.trim_end();
    let cut = cut
        .strip_suffix("...")
        .or_else(|| cut.strip_suffix('\u{2026}'))?;
    // The last word can be cut in the middle: drop it.
    let keep = cut
        .trim_end_matches(|c: char| c.is_alphanumeric())
        .trim_end_matches(|c: char| !c.is_alphanumeric() && c != ')' && c != ']');
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let kept = words(keep);
    if kept.len() < 2 {
        return None;
    }
    let path = reqwest::Url::parse(info_url).ok()?;
    let last = path.path_segments()?.rfind(|s| !s.is_empty())?;
    let slug = last.rsplit_once('.').map_or(last, |(name, _)| name);
    let slug_text = percent_encoding::percent_decode_str(slug).decode_utf8_lossy();
    let original: Vec<&str> = slug_text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let lower: Vec<String> = original.iter().map(|w| w.to_lowercase()).collect();
    let start = (0..=lower.len().saturating_sub(kept.len()))
        .find(|&i| lower.get(i..i + kept.len()) == Some(&kept[..]))?;
    let mut rest: Vec<&str> = original[start + kept.len()..].to_vec();
    // The site's id at the end of the slug ("tt4553498", "12345").
    if rest.last().is_some_and(|w| {
        let digits = w.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        !digits.is_empty() && digits.len() >= 4 && digits.chars().all(|c| c.is_ascii_digit())
    }) {
        rest.pop();
    }
    if rest.is_empty() {
        return None;
    }
    Some(format!("{} {}", keep.trim_end(), rest.join(" ")))
}

/// A magnet link from an info hash, for a result that has no other link,
/// or whose link does not work. Torrent apps find the peers through DHT.
pub fn magnet_from_hash(hash: &str) -> String {
    format!("magnet:?xt=urn:btih:{}", hash.to_ascii_lowercase())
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
    "ps5",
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
            1180 => "ps4",
            4050 => "win",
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
            "ps4" => "ps4",
            "ps5" => "ps5",
            // PlayStation title ids: CUSA00900 is a PS4 game, PPSA01234 a PS5 game.
            w if is_title_id(w, "cusa") => "ps4",
            w if is_title_id(w, "ppsa") => "ps5",
            "psp" => "psp",
            "x360" | "xbox360" => "x360",
            "ngc" | "gamecube" => "gc",
            "dreamcast" => "dc",
            "genesis" | "megadrive" => "md",
            // Groups that release PC games only.
            "fitgirl" | "dodi" | "elamigos" | "gog" | "steamrip" => "win",
            _ => continue,
        };
        return Platform(id);
    }
    Platform::from_label(raw)
}

fn is_title_id(word: &str, prefix: &str) -> bool {
    word.strip_prefix(prefix)
        .is_some_and(|d| d.len() == 5 && d.chars().all(|c| c.is_ascii_digit()))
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
    fn finds_ps4_and_pc_games() {
        assert_eq!(
            torrent_platform(
                "[PS4] Bloodborne: Game of the Year Edition (v1.09) EUR - CUSA03173",
                &[1000u32]
            )
            .0,
            "ps4"
        );
        assert_eq!(
            torrent_platform(
                "Bloodborne Complete Edition v1 09 (CUSA00900) [AUCTOR TV]",
                &[1000u32]
            )
            .0,
            "ps4"
        );
        assert_eq!(
            torrent_platform("Bloodborne [FitGirl Repack]", &[1000u32]).0,
            "win"
        );
        assert_eq!(torrent_platform("Some Game [P] [ENG]", &[4050u32]).0, "win");
    }

    #[test]
    fn adds_the_cut_words_from_the_page_url() {
        assert_eq!(
            full_title(
                "Bloodborne - Game of the Year Edition (A0100-V0109) (CUSA03173) P...",
                "https://kickasstorrents.bz/t3-Bloodborne-Game-of-the-Year-Edition-A0100-V0109-CUSA03173-PS4-PKG-AUCTOR-TV-tt4553498.html"
            )
            .as_deref(),
            Some("Bloodborne - Game of the Year Edition (A0100-V0109) (CUSA03173) PS4 PKG AUCTOR TV")
        );
        assert_eq!(
            full_title(
                "Bloodborne - Complete Edition (A0109-V0100) (CUSA00900) PS4 PKG [...",
                "https://kickasstorrents.bz/t3-Bloodborne-Complete-Edition-A0109-V0100-CUSA00900-PS4-PKG-AUCTOR-TV-tt3788304.html"
            )
            .as_deref(),
            Some("Bloodborne - Complete Edition (A0109-V0100) (CUSA00900) PS4 PKG AUCTOR TV")
        );
        // A title that is not cut does not change.
        assert_eq!(
            full_title(
                "Bloodborne PS4 DUPLEX",
                "https://example.org/Bloodborne-PS4-DUPLEX-torrent-1.html"
            ),
            None
        );
    }

    fn hit(title: &str, hash: Option<&str>, seeders: u32, page: &str) -> TorrentHit {
        TorrentHit {
            title: title.into(),
            raw_title: title.into(),
            platform: Platform::UNKNOWN,
            regions: vec![],
            size: Some(31_568_009_625),
            seeders: Some(seeders),
            leechers: Some(1),
            indexers: vec!["site".into()],
            pack: false,
            score: 1.0,
            published: None,
            info_url: Some(page.into()),
            link: TorrentLink {
                info_hash: hash.map(str::to_string),
                ..Default::default()
            },
        }
    }

    #[test]
    fn keeps_different_torrents_apart() {
        // Same title and size, different info hashes: two torrents.
        let out = merge(vec![
            hit("Bloodborne", Some("aaaa"), 1, "a"),
            hit("Bloodborne", Some("bbbb"), 8, "b"),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].seeders, Some(8));
        assert_eq!(out[0].info_url.as_deref(), Some("b"));
        // One torrent from two sites: the numbers and the page of one site.
        let out = merge(vec![
            hit("Bloodborne", Some("aaaa"), 1, "a"),
            hit("Bloodborne", Some("aaaa"), 8, "b"),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].seeders, Some(8));
        assert_eq!(out[0].info_url.as_deref(), Some("b"));
    }

    #[test]
    fn uses_the_prowlarr_magnet_link() {
        let r: Release = serde_json::from_value(serde_json::json!({
            "title": "Bloodborne",
            "guid": "g",
            "indexerId": 6,
            "magnetUrl": "http://127.0.0.1:19697/6/download?apikey=SECRET&link=abc",
            "infoHash": "1AE331B7D6B428A9C11992EDBB19A019DCBA5CC5"
        }))
        .unwrap();
        let hit = to_hit(r, "SECRET", &Query::new("bloodborne")).unwrap();
        assert_eq!(
            hit.link.download_url.as_deref(),
            Some("http://127.0.0.1:19697/6/download?link=abc")
        );
        assert_eq!(hit.link.magnet, None);
        assert_eq!(
            magnet_from_hash(hit.link.info_hash.as_deref().unwrap()),
            "magnet:?xt=urn:btih:1ae331b7d6b428a9c11992edbb19a019dcba5cc5"
        );
    }

    #[test]
    fn finds_the_info_hash() {
        use sha1::Digest as _;
        let info = b"d6:lengthi5e4:name3:abc12:piece lengthi16384e6:pieces0:e";
        let mut file = b"d8:announce3:url4:info".to_vec();
        file.extend_from_slice(info);
        file.push(b'e');
        let want: String = sha1::Sha1::digest(info)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(info_hash(&file), Some(want));
        assert_eq!(info_hash(b"not a torrent"), None);
    }

    #[test]
    fn removes_the_api_key() {
        assert_eq!(
            strip_api_key("http://h:9696/1/download?apikey=SECRET&link=abc", "SECRET"),
            "http://h:9696/1/download?link=abc"
        );
    }
}
