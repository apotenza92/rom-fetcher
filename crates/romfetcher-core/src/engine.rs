//! Runs one query on all enabled sources at the same time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::group::{GameGroup, group_results};
use crate::model::{RomEntry, SourceId};
use crate::settings::{AppPaths, Settings};
use crate::sources::Source;
use crate::sources::internet_archive::{CatalogItem, InternetArchive};
use crate::sources::planetemu::PlanetEmu;
use crate::sources::prowlarr::{Prowlarr, TorrentHit};
use crate::sources::vimm::Vimm;

pub struct Engine {
    pub archive: Arc<InternetArchive>,
    sources: Vec<Arc<dyn Source>>,
    paths: AppPaths,
}

#[derive(Debug, Clone)]
pub struct SourceReport {
    pub source: SourceId,
    pub results: usize,
    pub error: Option<String>,
    pub elapsed: Duration,
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub query: String,
    pub groups: Vec<GameGroup>,
    /// Torrents from Prowlarr, in their own list: their titles are not
    /// clean set names, and many are packs.
    pub torrents: Vec<TorrentHit>,
    pub reports: Vec<SourceReport>,
}

impl Engine {
    pub fn new(paths: &AppPaths, settings: &Settings) -> Engine {
        let extra = settings
            .extra_archive_items
            .iter()
            .map(|e| CatalogItem {
                platform: e.platform.0.to_string(),
                item: e.item.clone(),
                label: e.item.clone(),
            })
            .collect();
        let archive = Arc::new(InternetArchive::new(paths.cache_dir.clone(), extra));
        let sources: Vec<Arc<dyn Source>> = vec![
            archive.clone(),
            Arc::new(Vimm::new(paths.clone())),
            Arc::new(PlanetEmu::new()),
        ];
        Engine {
            archive,
            sources,
            paths: paths.clone(),
        }
    }

    /// The Prowlarr client when Prowlarr is set up and on. A managed
    /// Prowlarr is started first when it is not running.
    pub fn prowlarr(&self, settings: &Settings) -> Option<Prowlarr> {
        if !settings.source_enabled(SourceId::Prowlarr) {
            return None;
        }
        let client = Prowlarr::new(&settings.prowlarr)?;
        if settings.prowlarr.managed && client.status().is_err() {
            let _ = crate::managed::ensure_running(&self.paths, settings);
        }
        Some(client)
    }

    /// Search every enabled source in parallel, then group and rank.
    pub fn search(&self, query: &str, settings: &Settings) -> SearchOutcome {
        let query = query.trim().to_string();
        let mut reports = Vec::new();
        let mut entries: Vec<RomEntry> = Vec::new();
        let mut torrents: Vec<TorrentHit> = Vec::new();
        if !query.is_empty() {
            // Each site also gets the other ways to write the query
            // ("final fantasy x" for "final fantasy 10").
            let variants = crate::search::query_variants(&query);
            let (results, torrent_result) = std::thread::scope(|scope| {
                let prowlarr = scope.spawn(|| {
                    let start = Instant::now();
                    self.prowlarr(settings).map(|p| {
                        let r = p.search(
                            &query,
                            &settings.prowlarr.indexers,
                            settings.prowlarr.min_seeders,
                        );
                        (r, start.elapsed())
                    })
                });
                let handles: Vec<_> = self
                    .sources
                    .iter()
                    .filter(|s| settings.source_enabled(s.id()) && s.id() != SourceId::Prowlarr)
                    .map(|s| {
                        let variants = &variants;
                        scope.spawn(move || {
                            let start = Instant::now();
                            let result = std::thread::scope(|inner| {
                                let runs: Vec<_> = variants
                                    .iter()
                                    .map(|v| inner.spawn(move || s.search(v)))
                                    .collect();
                                let mut rows = Vec::new();
                                let mut first_error = None;
                                let mut any_ok = false;
                                for run in runs {
                                    match run.join().unwrap() {
                                        Ok(r) => {
                                            any_ok = true;
                                            rows.extend(r);
                                        }
                                        Err(e) => {
                                            first_error.get_or_insert(e);
                                        }
                                    }
                                }
                                match (any_ok, first_error) {
                                    (false, Some(e)) => Err(e),
                                    _ => Ok(dedup_entries(rows)),
                                }
                            });
                            (s.id(), result, start.elapsed())
                        })
                    })
                    .collect();
                let results: Vec<(SourceId, anyhow::Result<Vec<RomEntry>>, Duration)> =
                    handles.into_iter().map(|h| h.join().unwrap()).collect();
                (results, prowlarr.join().unwrap())
            });
            if let Some((result, elapsed)) = torrent_result {
                match result {
                    Ok(hits) => {
                        reports.push(SourceReport {
                            source: SourceId::Prowlarr,
                            results: hits.len(),
                            error: None,
                            elapsed,
                        });
                        torrents = hits;
                    }
                    Err(e) => reports.push(SourceReport {
                        source: SourceId::Prowlarr,
                        results: 0,
                        error: Some(format!("{e:#}")),
                        elapsed,
                    }),
                }
            }
            for (source, result, elapsed) in results {
                match result {
                    Ok(rows) => {
                        reports.push(SourceReport {
                            source,
                            results: rows.len(),
                            error: None,
                            elapsed,
                        });
                        entries.extend(rows);
                    }
                    Err(e) => reports.push(SourceReport {
                        source,
                        results: 0,
                        error: Some(format!("{e:#}")),
                        elapsed,
                    }),
                }
            }
        }
        SearchOutcome {
            groups: group_results(&query, entries, settings),
            torrents,
            query,
            reports,
        }
    }
}

/// True when a file with the entry's name is already in its target folder.
pub fn already_downloaded(entry: &RomEntry, settings: &Settings) -> bool {
    entry
        .file_name
        .as_deref()
        .is_some_and(|name| settings.target_dir(entry.platform).join(name).exists())
}

/// Remove rows that two forms of the query both found.
fn dedup_entries(rows: Vec<RomEntry>) -> Vec<RomEntry> {
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter(|r| seen.insert((r.page_url.clone(), r.name.clone(), r.platform)))
        .collect()
}
