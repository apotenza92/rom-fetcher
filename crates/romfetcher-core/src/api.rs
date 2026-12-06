//! A stable JSON view of results and settings changes, for the CLI and the
//! MCP server. Agents read these field names, so change them with care.

use std::path::PathBuf;

use serde::Serialize;

use crate::group::{GameGroup, Version};
use crate::model::SourceId;
use crate::naming::Region;
use crate::platform::{PLATFORMS, Platform};
use crate::settings::Settings;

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
/// `source.<internet-archive|vimm|planet-emu>`.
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
        "quiver_data_dir" => {
            settings.quiver_data_dir = (!value.trim().is_empty()).then(|| PathBuf::from(value))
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
    }
}
