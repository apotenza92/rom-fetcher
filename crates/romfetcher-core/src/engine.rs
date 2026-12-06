//! Runs one query on all enabled sources at the same time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::group::{GameGroup, group_results};
use crate::model::{RomEntry, SourceId};
use crate::settings::{AppPaths, Settings};
use crate::sources::Source;
use crate::sources::internet_archive::{CatalogItem, InternetArchive};
use crate::sources::planetemu::PlanetEmu;
use crate::sources::vimm::Vimm;

pub struct Engine {
    pub archive: Arc<InternetArchive>,
    sources: Vec<Arc<dyn Source>>,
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
            Arc::new(Vimm::new()),
            Arc::new(PlanetEmu::new()),
        ];
        Engine { archive, sources }
    }

    /// Search every enabled source in parallel, then group and rank.
    pub fn search(&self, query: &str, settings: &Settings) -> SearchOutcome {
        let query = query.trim().to_string();
        let mut reports = Vec::new();
        let mut entries: Vec<RomEntry> = Vec::new();
        if !query.is_empty() {
            let results: Vec<(SourceId, anyhow::Result<Vec<RomEntry>>, Duration)> =
                std::thread::scope(|scope| {
                    let handles: Vec<_> = self
                        .sources
                        .iter()
                        .filter(|s| settings.source_enabled(s.id()))
                        .map(|s| {
                            let q = query.as_str();
                            scope.spawn(move || {
                                let start = Instant::now();
                                (s.id(), s.search(q), start.elapsed())
                            })
                        })
                        .collect();
                    handles.into_iter().map(|h| h.join().unwrap()).collect()
                });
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
