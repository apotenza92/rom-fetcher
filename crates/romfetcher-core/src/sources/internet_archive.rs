//! Internet Archive (archive.org) No-Intro and Redump sets.
//!
//! archive.org full-text search does not look inside items, so ROMFetcher
//! keeps a local index: the file list of each catalog item, read from the
//! public metadata API and stored in the cache folder. Searches run against
//! that index, which also gives sizes and checksums for deduplication and
//! download checks.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::{Source, archive_login};
use crate::http;
use crate::model::{Fetch, Hashes, RomEntry, SourceId};
use crate::naming::{ParsedName, parse_name, strip_extension};
use crate::platform::{Platform, platform_from_str};
use crate::search::Query;

const BUILT_IN_CATALOG: &str = include_str!("../../catalog/internet-archive.json");
const INDEX_MAX_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const MAX_RESULTS: usize = 400;
/// Why a result of a set that needs a login does not download.
pub const LOGIN_NEEDED: &str = "This archive.org set needs a free archive.org account. Sign in to archive.org on the ROM & ISO tab.";

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogItem {
    pub platform: String,
    pub item: String,
    pub label: String,
}

#[derive(Deserialize)]
struct CatalogFile {
    items: Vec<CatalogItem>,
}

pub fn built_in_catalog() -> Vec<CatalogItem> {
    serde_json::from_str::<CatalogFile>(BUILT_IN_CATALOG)
        .expect("the built-in catalog is valid JSON")
        .items
}

/// The cached file list of one archive.org item.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ItemIndex {
    pub item: String,
    pub platform: Platform,
    pub label: String,
    /// The item needs an archive.org login to download.
    pub restricted: bool,
    pub fetched_at: SystemTime,
    pub files: Vec<IndexedFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexedFile {
    pub name: String,
    pub size: Option<u64>,
    pub crc32: Option<String>,
    pub md5: Option<String>,
    pub sha1: Option<String>,
}

/// One searchable row: the file plus its parsed name, made once at load.
struct Row {
    item: Arc<ItemMeta>,
    file: IndexedFile,
    parsed: ParsedName,
}

struct ItemMeta {
    item: String,
    platform: Platform,
    label: String,
    restricted: bool,
}

pub struct InternetArchive {
    client: reqwest::blocking::Client,
    cache_dir: PathBuf,
    catalog: Vec<CatalogItem>,
    rows: Mutex<Option<Arc<Vec<Row>>>>,
}

/// Progress while the index builds: (items done, items total).
pub type IndexProgress<'a> = &'a (dyn Fn(usize, usize) + Sync);

impl InternetArchive {
    pub fn new(cache_dir: PathBuf, extra: Vec<CatalogItem>) -> Self {
        let mut catalog = built_in_catalog();
        for item in extra {
            if !catalog.iter().any(|c| c.item == item.item) {
                catalog.push(item);
            }
        }
        Self {
            client: http::client(),
            cache_dir: cache_dir.join("internet-archive"),
            catalog,
            rows: Mutex::new(None),
        }
    }

    pub fn catalog(&self) -> &[CatalogItem] {
        &self.catalog
    }

    fn cache_file(&self, item: &str) -> PathBuf {
        self.cache_dir.join(format!(
            "{}.json",
            crate::settings::sanitize_file_name(item)
        ))
    }

    fn load_cached(&self, item: &str) -> Option<ItemIndex> {
        let text = std::fs::read_to_string(self.cache_file(item)).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Make sure every catalog item has a fresh index on disk, then load
    /// all of them into memory. `force` reloads every item from archive.org.
    pub fn build_index(&self, force: bool, progress: IndexProgress) -> anyhow::Result<IndexStats> {
        std::fs::create_dir_all(&self.cache_dir)?;
        let total = self.catalog.len();
        let done = std::sync::atomic::AtomicUsize::new(0);
        let failures = Mutex::new(Vec::new());
        let results = Mutex::new(Vec::new());
        let next = std::sync::atomic::AtomicUsize::new(0);

        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(entry) = self.catalog.get(i) else {
                            break;
                        };
                        let cached = self.load_cached(&entry.item).filter(|c| {
                            !force
                                && c.fetched_at
                                    .elapsed()
                                    .map(|age| age < INDEX_MAX_AGE)
                                    .unwrap_or(false)
                        });
                        let index = match cached {
                            Some(c) => Ok(c),
                            None => self.fetch_item(entry).inspect(|index| {
                                if let Ok(json) = serde_json::to_vec(index) {
                                    let _ = std::fs::write(self.cache_file(&entry.item), json);
                                }
                            }),
                        };
                        match index {
                            Ok(index) => results.lock().unwrap().push(index),
                            Err(e) => {
                                // Use a stale copy when archive.org does not answer.
                                if let Some(stale) = self.load_cached(&entry.item) {
                                    results.lock().unwrap().push(stale);
                                }
                                failures
                                    .lock()
                                    .unwrap()
                                    .push(format!("{}: {e:#}", entry.item));
                            }
                        }
                        let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        progress(n, total);
                    }
                });
            }
        });

        let indexes = results.into_inner().unwrap();
        let stats = IndexStats {
            items: indexes.len(),
            files: indexes.iter().map(|i| i.files.len()).sum(),
            failures: failures.into_inner().unwrap(),
        };
        *self.rows.lock().unwrap() = Some(Arc::new(make_rows(indexes)));
        Ok(stats)
    }

    fn fetch_item(&self, entry: &CatalogItem) -> anyhow::Result<ItemIndex> {
        let url = format!("https://archive.org/metadata/{}", entry.item);
        let meta: Metadata = self.client.get(url).send()?.error_for_status()?.json()?;
        if meta.files.is_empty() {
            anyhow::bail!("archive.org returned no files (the item can be dark or removed)");
        }
        let restricted = meta
            .metadata
            .get("access-restricted-item")
            .and_then(|v| v.as_str())
            .is_some_and(|v| v == "true");
        let files = meta
            .files
            .into_iter()
            .filter(|f| f.source.as_deref() == Some("original") && is_rom_file(&f.name))
            .map(|f| IndexedFile {
                size: f.size.and_then(|s| s.parse().ok()),
                crc32: f.crc32,
                md5: f.md5,
                sha1: f.sha1,
                name: f.name,
            })
            .collect();
        Ok(ItemIndex {
            item: entry.item.clone(),
            platform: platform_from_str(&entry.platform),
            label: entry.label.clone(),
            restricted,
            fetched_at: SystemTime::now(),
            files,
        })
    }

    fn rows(&self) -> anyhow::Result<Arc<Vec<Row>>> {
        if let Some(rows) = self.rows.lock().unwrap().clone() {
            return Ok(rows);
        }
        self.build_index(false, &|_, _| {})?;
        Ok(self.rows.lock().unwrap().clone().unwrap_or_default())
    }

    /// Files whose name without extension is `stem` (case does not matter),
    /// for example `GoldenEye 007 (USA)`.
    pub fn find_by_name(&self, stem: &str) -> anyhow::Result<Vec<RomEntry>> {
        let rows = self.rows()?;
        let signed_in = archive_login::signed_in();
        let wanted = strip_extension(stem).trim().to_lowercase();
        Ok(rows
            .iter()
            .filter(|row| {
                let base = row.file.name.rsplit('/').next().unwrap_or(&row.file.name);
                strip_extension(base).to_lowercase() == wanted
            })
            .map(|row| to_entry(row, signed_in))
            .collect())
    }

    pub fn is_loaded(&self) -> bool {
        self.rows.lock().unwrap().is_some()
    }
}

#[derive(Debug, Default)]
pub struct IndexStats {
    pub items: usize,
    pub files: usize,
    pub failures: Vec<String>,
}

fn make_rows(indexes: Vec<ItemIndex>) -> Vec<Row> {
    let mut rows = Vec::new();
    for index in indexes {
        let meta = Arc::new(ItemMeta {
            item: index.item,
            platform: index.platform,
            label: index.label,
            restricted: index.restricted,
        });
        for file in index.files {
            let base = file.name.rsplit('/').next().unwrap_or(&file.name);
            rows.push(Row {
                parsed: parse_name(base),
                item: meta.clone(),
                file,
            });
        }
    }
    rows
}

fn is_rom_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("/dats/") || lower.starts_with("dats/") {
        return false;
    }
    // strip_extension only strips known ROM and archive extensions.
    strip_extension(name).len() < name.rsplit(['/', '\\']).next().unwrap_or(name).len()
}

impl Source for InternetArchive {
    fn id(&self) -> SourceId {
        SourceId::InternetArchive
    }

    fn search(&self, query: &str) -> anyhow::Result<Vec<RomEntry>> {
        let rows = self.rows()?;
        let q = Query::new(query);
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits: Vec<(f32, &Row)> = rows
            .iter()
            .filter_map(|row| q.score(&row.parsed.title).map(|s| (s, row)))
            .collect();
        hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        hits.truncate(MAX_RESULTS);
        let signed_in = archive_login::signed_in();
        Ok(hits
            .into_iter()
            .map(|(_, row)| to_entry(row, signed_in))
            .collect())
    }
}

/// A result row. A set that needs a login downloads directly only when
/// ROMFetcher has an archive.org sign-in.
fn to_entry(row: &Row, signed_in: bool) -> RomEntry {
    let item = &row.item.item;
    let page_url = format!("https://archive.org/details/{item}");
    let base = row.file.name.rsplit('/').next().unwrap_or(&row.file.name);
    let fetch = if row.item.restricted && !signed_in {
        Fetch::Browser {
            reason: LOGIN_NEEDED.into(),
        }
    } else {
        Fetch::Direct {
            url: format!(
                "https://archive.org/download/{item}/{}",
                http::encode_path(&row.file.name)
            ),
        }
    };
    RomEntry {
        source: SourceId::InternetArchive,
        platform: row.item.platform,
        name: strip_extension(base).to_string(),
        file_name: Some(base.to_string()),
        parsed: row.parsed.clone(),
        size: row.file.size,
        hashes: Hashes {
            crc32: row.file.crc32.clone(),
            md5: row.file.md5.clone(),
            sha1: row.file.sha1.clone(),
        },
        page_url,
        fetch,
        collection: Some(row.item.label.clone()),
    }
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(default)]
    files: Vec<MetaFile>,
    #[serde(default)]
    metadata: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct MetaFile {
    name: String,
    source: Option<String>,
    size: Option<String>,
    crc32: Option<String>,
    md5: Option<String>,
    sha1: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_parses_and_platforms_exist() {
        let catalog = built_in_catalog();
        assert!(catalog.len() > 50);
        for item in &catalog {
            assert!(
                Platform::from_id(&item.platform).is_some(),
                "unknown platform {}",
                item.platform
            );
        }
    }

    #[test]
    fn keeps_only_rom_files() {
        assert!(is_rom_file("Super Mario World (USA).zip"));
        assert!(is_rom_file("psp-chd-zstd/N Plus (Europe).chd"));
        assert!(!is_rom_file("nointro.md_meta.xml"));
        assert!(!is_rom_file("x/DATs/original-Redump.dat"));
        assert!(!is_rom_file("cover.jpg"));
    }

    #[test]
    fn searches_an_index() {
        let rows = make_rows(vec![ItemIndex {
            item: "set".into(),
            platform: Platform("snes"),
            label: "Set".into(),
            restricted: false,
            fetched_at: SystemTime::now(),
            files: vec![
                IndexedFile {
                    name: "Super Mario World (USA).zip".into(),
                    size: Some(10),
                    crc32: Some("abcd".into()),
                    md5: None,
                    sha1: None,
                },
                IndexedFile {
                    name: "Super Metroid (Japan, USA) (En,Ja).zip".into(),
                    size: Some(20),
                    crc32: None,
                    md5: None,
                    sha1: None,
                },
            ],
        }]);
        let ia = InternetArchive {
            client: http::client(),
            cache_dir: PathBuf::new(),
            catalog: Vec::new(),
            rows: Mutex::new(Some(Arc::new(rows))),
        };
        let hits = ia.search("mario world").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].fetch,
            Fetch::Direct {
                url: "https://archive.org/download/set/Super%20Mario%20World%20%28USA%29.zip"
                    .into()
            }
        );
    }
}
