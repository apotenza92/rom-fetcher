//! User settings, stored as JSON in the platform config folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use crate::model::SourceId;
use crate::naming::Region;
use crate::platform::Platform;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The folder for downloads when no platform folder is set.
    pub download_dir: PathBuf,
    /// Put each download in a sub-folder named after its platform.
    pub sort_by_platform: bool,
    /// Folders for single platforms. These replace `download_dir`.
    pub platform_dirs: BTreeMap<Platform, PathBuf>,
    /// Regions from most to least preferred. Results for other regions come last.
    pub region_priority: Vec<Region>,
    /// Show one row for each game (the best version) and keep the other
    /// versions under it.
    pub group_versions: bool,
    pub hide: HideFilters,
    pub sources: BTreeMap<SourceId, bool>,
    /// Extra archive.org item ids to index, in addition to the built-in catalog.
    pub extra_archive_items: Vec<ExtraItem>,
    /// Check CRC32 or SHA-1 after a download when the source gives one.
    pub verify_downloads: bool,
    pub max_parallel_downloads: usize,
    /// Quiver Launcher's data folder, when it is not in the standard place
    /// (for example a portable copy).
    pub quiver_data_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HideFilters {
    pub betas_and_protos: bool,
    pub demos: bool,
    pub hacks_and_translations: bool,
    pub bad_dumps: bool,
    pub unlicensed: bool,
}

impl Default for HideFilters {
    fn default() -> Self {
        Self {
            betas_and_protos: true,
            demos: true,
            hacks_and_translations: false,
            bad_dumps: true,
            unlicensed: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraItem {
    pub platform: Platform,
    pub item: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            sort_by_platform: true,
            platform_dirs: BTreeMap::new(),
            region_priority: vec![Region::Usa, Region::World, Region::Europe, Region::Japan],
            group_versions: true,
            hide: HideFilters::default(),
            sources: SourceId::ALL.iter().map(|s| (*s, true)).collect(),
            extra_archive_items: Vec::new(),
            verify_downloads: true,
            max_parallel_downloads: 2,
            quiver_data_dir: None,
        }
    }
}

fn default_download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ROMs")
}

impl Settings {
    pub fn source_enabled(&self, source: SourceId) -> bool {
        self.sources.get(&source).copied().unwrap_or(true)
    }

    /// The folder that a download for this platform goes to.
    pub fn target_dir(&self, platform: Platform) -> PathBuf {
        if let Some(dir) = self.platform_dirs.get(&platform) {
            return dir.clone();
        }
        if self.sort_by_platform {
            self.download_dir.join(sanitize_file_name(platform.name()))
        } else {
            self.download_dir.clone()
        }
    }

    /// 0 for the first region in the priority list; regions not in the list
    /// rank after all listed ones.
    pub fn region_rank(&self, regions: &[Region]) -> usize {
        regions
            .iter()
            .filter_map(|r| {
                self.region_priority.iter().position(|p| p == r).or(
                    // "World" counts as a match for every listed region.
                    if *r == Region::World && !self.region_priority.is_empty() {
                        Some(self.region_priority.len().saturating_sub(1).min(1))
                    } else {
                        None
                    },
                )
            })
            .min()
            .unwrap_or(self.region_priority.len() + 1)
    }

    pub fn load(path: &Path) -> anyhow::Result<Settings> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("could not read settings from {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("could not open {}", path.display())),
        }
    }

    /// Write the settings atomically: a temporary file, then a rename.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// The folders that ROMFetcher uses for its own files.
#[derive(Clone, Debug)]
pub struct AppPaths {
    pub settings_file: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    pub fn standard() -> AppPaths {
        // ROMFETCHER_HOME keeps test and review runs apart from real data.
        if let Some(home) = std::env::var_os("ROMFETCHER_HOME") {
            let home = PathBuf::from(home);
            return AppPaths {
                settings_file: home.join("settings.json"),
                cache_dir: home.join("cache"),
            };
        }
        let config = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ROMFetcher");
        let cache = dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ROMFetcher");
        AppPaths {
            settings_file: config.join("settings.json"),
            cache_dir: cache,
        }
    }
}

/// Replace characters that file systems do not accept.
pub fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() {
        "_".into()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_rank_follows_priority() {
        let s = Settings::default();
        assert_eq!(s.region_rank(&[Region::Usa]), 0);
        assert_eq!(s.region_rank(&[Region::Japan, Region::Europe]), 2);
        assert!(s.region_rank(&[Region::Brazil]) > 3);
    }

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings::default();
        s.platform_dirs
            .insert(Platform("snes"), PathBuf::from("/roms/snes"));
        s.region_priority = vec![Region::Europe, Region::Usa];
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
    }

    #[test]
    fn target_dir_uses_platform_override() {
        let mut s = Settings {
            download_dir: PathBuf::from("/dl"),
            ..Settings::default()
        };
        assert_eq!(
            s.target_dir(Platform("gba")),
            PathBuf::from("/dl").join("Game Boy Advance")
        );
        s.platform_dirs
            .insert(Platform("gba"), PathBuf::from("/gba"));
        assert_eq!(s.target_dir(Platform("gba")), PathBuf::from("/gba"));
    }
}
