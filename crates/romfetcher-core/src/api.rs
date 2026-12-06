//! A stable JSON view of results and settings changes, for the CLI and the
//! MCP server. Agents read these field names, so change them with care.

use std::path::PathBuf;

use serde::Serialize;

use crate::group::{GameGroup, Version};
use crate::model::SourceId;
use crate::naming::Region;
use crate::platform::{PLATFORMS, Platform};
use crate::settings::{Settings, TorrentAction};
use crate::sources::prowlarr::TorrentHit;

#[derive(Debug, Serialize)]
pub struct GameView {
    /// `3` is the third result; download it to get its best version.
    pub id: String,
    pub title: String,
    pub platform: String,
    pub platform_name: String,
    pub sources: Vec<&'static str>,
    pub best_version: VersionView,
    pub other_versions: Vec<VersionView>,
}

#[derive(Debug, Serialize)]
pub struct VersionView {
    /// `3.2` is the second version of the third result.
    pub id: String,
    pub label: String,
    pub regions: Vec<&'static str>,
    pub files: Vec<String>,
    pub size_bytes: Option<u64>,
    pub sources: Vec<&'static str>,
    /// False when every mirror needs a browser (a human check or a login).
    pub downloadable: bool,
    pub page_url: String,
}

pub fn game_view(index: usize, g: &GameGroup, max_versions: usize) -> GameView {
    let id = (index + 1).to_string();
    GameView {
        title: g.title.clone(),
        platform: g.platform.0.to_string(),
        platform_name: g.platform.name().to_string(),
        sources: g.sources().iter().map(|s| s.name()).collect(),
        best_version: version_view(&format!("{id}.1"), g.best()),
        other_versions: g
            .versions
            .iter()
            .enumerate()
            .skip(1)
            .take(max_versions)
            .map(|(i, v)| version_view(&format!("{id}.{}", i + 1), v))
            .collect(),
        id,
    }
}

pub fn version_view(id: &str, v: &Version) -> VersionView {
    VersionView {
        id: id.to_string(),
        label: v.label(),
        regions: v.regions().iter().map(|r| r.label()).collect(),
        files: v
            .parts
            .iter()
            .map(|p| {
                let e = p.best();
                e.file_name.clone().unwrap_or_else(|| e.name.clone())
            })
            .collect(),
        size_bytes: v.total_size(),
        sources: v.sources().iter().map(|s| s.name()).collect(),
        downloadable: v.can_download(),
        page_url: v.best().page_url.clone(),
    }
}

#[derive(Debug, Serialize)]
pub struct TorrentView {
    /// `t3` is the third torrent.
    pub id: String,
    pub title: String,
    pub raw_title: String,
    pub platform: String,
    pub platform_name: String,
    pub regions: Vec<&'static str>,
    pub size_bytes: Option<u64>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub indexers: Vec<String>,
    /// A full set of many games. Use a file name to get one game from it.
    pub pack: bool,
    pub info_url: Option<String>,
}

pub fn torrent_view(index: usize, t: &TorrentHit) -> TorrentView {
    TorrentView {
        id: format!("t{}", index + 1),
        title: t.title.clone(),
        raw_title: t.raw_title.clone(),
        platform: t.platform.0.to_string(),
        platform_name: t.platform.name().to_string(),
        regions: t.regions.iter().map(|r| r.label()).collect(),
        size_bytes: t.size,
        seeders: t.seeders,
        leechers: t.leechers,
        indexers: t.indexers.clone(),
        pack: t.pack,
        info_url: t.info_url.clone(),
    }
}

/// Find a torrent by id: `t3`.
pub fn find_torrent<'a>(torrents: &'a [TorrentHit], id: &str) -> Option<&'a TorrentHit> {
    let n: usize = id.strip_prefix('t')?.parse().ok()?;
    torrents.get(n.checked_sub(1)?)
}

/// Keep only torrents for one platform. Torrents with no known platform stay.
pub fn filter_torrents(torrents: Vec<TorrentHit>, platform: Option<&str>) -> Vec<TorrentHit> {
    let Some(label) = platform.filter(|p| !p.trim().is_empty()) else {
        return torrents;
    };
    let wanted = Platform::from_id(label).unwrap_or_else(|| Platform::from_label(label));
    torrents
        .into_iter()
        .filter(|t| t.platform == wanted || t.platform == Platform::UNKNOWN)
        .collect()
}

/// Find a version by id: `3` (best version of result 3) or `3.2`.
pub fn find_version<'a>(groups: &'a [GameGroup], id: &str) -> Option<&'a Version> {
    let (game, version) = match id.split_once('.') {
        Some((g, v)) => (g.parse::<usize>().ok()?, v.parse::<usize>().ok()?),
        None => (id.parse::<usize>().ok()?, 1),
    };
    groups
        .get(game.checked_sub(1)?)?
        .versions
        .get(version.checked_sub(1)?)
}

/// Keep only results for one platform, given by id or name.
pub fn filter_platform(groups: Vec<GameGroup>, platform: Option<&str>) -> Vec<GameGroup> {
    let Some(label) = platform.filter(|p| !p.trim().is_empty()) else {
        return groups;
    };
    let wanted = Platform::from_id(label).unwrap_or_else(|| Platform::from_label(label));
    groups
        .into_iter()
        .filter(|g| g.platform == wanted)
        .collect()
}

#[derive(Debug, Serialize)]
pub struct PlatformView {
    pub id: &'static str,
    pub name: &'static str,
}

pub fn platforms() -> Vec<PlatformView> {
    PLATFORMS
        .iter()
        .map(|p| PlatformView {
            id: p.id,
            name: p.name,
        })
        .collect()
}

/// Change one setting by name. Keys:
/// `download_dir`, `regions` (comma list), `group_versions`,
/// `sort_by_platform`, `verify_downloads`, `platform_dir.<platform>`,
/// `hide.<betas_and_protos|demos|hacks_and_translations|bad_dumps|unlicensed>`,
/// `source.<internet-archive|vimm|planet-emu|prowlarr>`, `prowlarr.url`,
/// `prowlarr.api_key`, `prowlarr.indexers` (comma list of ids),
/// `prowlarr.min_seeders`, `torrent.action` (file, builtin, open or prowlarr),
/// `torrent.bind_interface`.
pub fn set_setting(settings: &mut Settings, key: &str, value: &str) -> anyhow::Result<()> {
    let flag = || -> anyhow::Result<bool> {
        match value.trim().to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" | "1" => Ok(true),
            "false" | "off" | "no" | "0" => Ok(false),
            other => anyhow::bail!("use true or false, not {other:?}"),
        }
    };
    match key {
        "download_dir" => settings.download_dir = PathBuf::from(value),
        "regions" => {
            let mut regions = Vec::new();
            for word in value.split(',').map(str::trim).filter(|w| !w.is_empty()) {
                let region = Region::parse(word)
                    .ok_or_else(|| anyhow::anyhow!("unknown region {word:?}"))?;
                if !regions.contains(&region) {
                    regions.push(region);
                }
            }
            settings.region_priority = regions;
        }
        "group_versions" => settings.group_versions = flag()?,
        "sort_by_platform" => settings.sort_by_platform = flag()?,
        "verify_downloads" => settings.verify_downloads = flag()?,
        "prowlarr.url" => {
            let url = value.trim().trim_end_matches('/');
            if !url.is_empty() && !url.starts_with("http://") && !url.starts_with("https://") {
                anyhow::bail!("the Prowlarr URL must start with http:// or https://");
            }
            settings.prowlarr.url = url.to_string();
            settings.prowlarr.managed = false;
        }
        "prowlarr.api_key" => settings.prowlarr.api_key = value.trim().to_string(),
        "prowlarr.indexers" => {
            settings.prowlarr.indexers = value
                .split(',')
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .map(|w| {
                    w.parse()
                        .map_err(|_| anyhow::anyhow!("{w:?} is not an indexer id"))
                })
                .collect::<anyhow::Result<_>>()?
        }
        "prowlarr.min_seeders" => {
            settings.prowlarr.min_seeders = value
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("use a number"))?
        }
        "torrent.action" => {
            settings.torrent.action = match value.trim().to_ascii_lowercase().as_str() {
                "file" | "torrent" | "save" => TorrentAction::File,
                "builtin" | "download" => TorrentAction::Builtin,
                "open" | "app" => TorrentAction::Open,
                "prowlarr" | "send" => TorrentAction::Prowlarr,
                other => anyhow::bail!("use file, builtin, open or prowlarr, not {other:?}"),
            }
        }
        "torrent.bind_interface" => {
            settings.torrent.bind_interface =
                (!value.trim().is_empty()).then(|| value.trim().to_string())
        }
        _ if key.starts_with("platform_dir.") => {
            let id = &key["platform_dir.".len()..];
            let platform = Platform::from_id(id)
                .ok_or_else(|| anyhow::anyhow!("unknown platform id {id:?}"))?;
            if value.trim().is_empty() {
                settings.platform_dirs.remove(&platform);
            } else {
                settings
                    .platform_dirs
                    .insert(platform, PathBuf::from(value));
            }
        }
        _ if key.starts_with("hide.") => {
            let on = flag()?;
            let h = &mut settings.hide;
            match &key["hide.".len()..] {
                "betas_and_protos" => h.betas_and_protos = on,
                "demos" => h.demos = on,
                "hacks_and_translations" => h.hacks_and_translations = on,
                "bad_dumps" => h.bad_dumps = on,
                "unlicensed" => h.unlicensed = on,
                other => anyhow::bail!("unknown filter {other:?}"),
            }
        }
        _ if key.starts_with("source.") => {
            let name = &key["source.".len()..];
            let source: SourceId = serde_json::from_value(serde_json::Value::String(name.into()))
                .map_err(|_| anyhow::anyhow!("unknown source {name:?}"))?;
            settings.sources.insert(source, flag()?);
        }
        _ => anyhow::bail!("unknown setting {key:?}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_settings_by_name() {
        let mut s = Settings::default();
        set_setting(&mut s, "regions", "europe, usa").unwrap();
        assert_eq!(s.region_priority, vec![Region::Europe, Region::Usa]);
        set_setting(&mut s, "platform_dir.gba", "/roms/gba").unwrap();
        assert_eq!(s.target_dir(Platform("gba")), PathBuf::from("/roms/gba"));
        set_setting(&mut s, "source.vimm", "off").unwrap();
        assert!(!s.source_enabled(SourceId::Vimm));
        set_setting(&mut s, "hide.demos", "false").unwrap();
        assert!(!s.hide.demos);
        assert!(set_setting(&mut s, "nonsense", "1").is_err());
        set_setting(&mut s, "prowlarr.url", "https://search.example.com/").unwrap();
        assert_eq!(s.prowlarr.url, "https://search.example.com");
        set_setting(&mut s, "torrent.action", "open").unwrap();
        assert_eq!(s.torrent.action, TorrentAction::Open);
        assert!(set_setting(&mut s, "prowlarr.url", "ftp://x").is_err());
    }
}
