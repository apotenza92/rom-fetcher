//! Companion for Quiver Launcher.
//!
//! Quiver's catalog says which file each port needs (`launcher.setupFiles`)
//! and lists the checksums of the dumps it accepts. Quiver itself never
//! downloads game files: at Play it looks for the player's copy in their
//! copy folders (`settings.copyFolders`) and in usual places such as
//! Downloads, and checks it.
//!
//! ROMFetcher reads Quiver's state files (read only), finds ports in the
//! library that still need a file, finds a candidate on archive.org, checks
//! the file inside the archive against Quiver's checksums, and saves only a
//! matching file into the copy folder. Quiver then finds it by itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use crate::download::{Outcome, download};
use crate::engine::Engine;
use crate::group::group_results;
use crate::model::{Fetch, RomEntry};
use crate::naming::{Region, parse_name};
use crate::platform::Platform;
use crate::settings::{Settings, sanitize_file_name};
use crate::sources::Source as _;
use crate::unpack::{self, Wanted};

const IDENTIFIER: &str = "com.quiverlauncher.app";
/// Game files above this size are not read into memory for checks.
const MAX_ROM_SIZE: u64 = 1 << 30;
const MAX_CANDIDATES: usize = 4;

/// Find Quiver's data folder: the setting, `QUIVER_DATA`, then the standard
/// places for each system (and the Flatpak's on Linux).
pub fn data_dir(settings: &Settings) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = &settings.quiver_data_dir {
        candidates.push(dir.clone());
    }
    if let Some(dir) = std::env::var_os("QUIVER_DATA") {
        candidates.push(PathBuf::from(dir));
    }
    // Tauri's app data folder: %APPDATA% on Windows, Application Support on
    // macOS, ~/.local/share on Linux.
    if cfg!(windows) {
        if let Some(d) = dirs::config_dir() {
            candidates.push(d.join(IDENTIFIER));
        }
    } else if let Some(d) = dirs::data_dir() {
        candidates.push(d.join(IDENTIFIER));
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(
            home.join(".var/app")
                .join(IDENTIFIER)
                .join("data")
                .join(IDENTIFIER),
        );
    }
    candidates
        .into_iter()
        .find(|d| d.join("library.json").exists() || d.join("installs.json").exists())
}

// --- Quiver's files (only the fields ROMFetcher reads) ---

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupFile {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub extensions: Option<Vec<String>>,
    #[serde(default)]
    pub accepted: Vec<SetupDump>,
    #[serde(default)]
    pub crc32: Option<Vec<KnownCrc>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SetupDump {
    pub algo: String,
    pub value: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct KnownCrc {
    pub value: String,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Deserialize)]
struct CatalogEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    consoles: Vec<String>,
    #[serde(default)]
    launcher: Option<Launcher>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Launcher {
    #[serde(default)]
    setup_files: Vec<SetupFile>,
}

#[derive(Deserialize)]
struct LibraryItem {
    id: String,
}

#[derive(Deserialize)]
struct Install {
    #[serde(default)]
    copies: BTreeMap<String, OwnCopy>,
}

#[derive(Deserialize)]
struct OwnCopy {
    #[serde(default)]
    path: String,
    #[serde(default)]
    yours: Option<bool>,
    #[serde(default)]
    wrong: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct QuiverSettings {
    #[serde(default)]
    copy_folders: BTreeMap<String, Vec<PathBuf>>,
}

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> anyhow::Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("could not read {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("could not open {}", path.display())),
    }
}

// --- What each port needs ---

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum NeedState {
    /// Quiver has a copy for this file.
    Given { path: String },
    /// A checked file is in a folder where Quiver looks; Quiver takes it at Play.
    Ready { path: PathBuf },
    /// Nothing yet.
    Missing,
    /// Quiver's port said the copy it had is wrong.
    Wrong { reason: String },
    /// ROMFetcher cannot get this kind of file (a folder of game files).
    Unsupported { reason: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Need {
    pub app_id: String,
    pub app_name: String,
    pub installed: bool,
    pub consoles: Vec<String>,
    pub platform: Platform,
    pub setup: SetupFile,
    pub required: bool,
    pub state: NeedState,
    /// Where ROMFetcher saves a file for this need.
    pub target_dir: PathBuf,
}

impl Need {
    pub fn wants_download(&self) -> bool {
        matches!(self.state, NeedState::Missing | NeedState::Wrong { .. })
    }
}

/// Read Quiver's files and list every setup file of every app in the
/// library or installed.
pub fn needs(quiver_dir: &Path, settings: &Settings) -> anyhow::Result<Vec<Need>> {
    let catalog: BTreeMap<String, CatalogEntry> = read_json(&quiver_dir.join("catalog.json"))?;
    let library: Vec<LibraryItem> = read_json(&quiver_dir.join("library.json"))?;
    let installs: BTreeMap<String, Install> = read_json(&quiver_dir.join("installs.json"))?;
    let qsettings: QuiverSettings = read_json(&quiver_dir.join("settings.json"))?;

    let mut ids: Vec<String> = library.into_iter().map(|l| l.id).collect();
    for id in installs.keys() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }

    let mut out = Vec::new();
    for id in ids {
        let Some(entry) = catalog.get(&id) else {
            continue;
        };
        let setup_files = entry
            .launcher
            .as_ref()
            .map(|l| l.setup_files.clone())
            .unwrap_or_default();
        let install = installs.get(&id);
        let platform = entry
            .consoles
            .iter()
            .map(|c| Platform::from_label(c))
            .find(|p| *p != Platform::UNKNOWN)
            .unwrap_or(Platform::UNKNOWN);
        let target_dir = target_dir(&qsettings, &entry.consoles, platform, settings);
        for setup in setup_files {
            let copy = install.and_then(|i| i.copies.get(&setup.id));
            let wanted = wanted_for(&setup, platform);
            let state = if setup.kind.as_deref() == Some("folder") {
                NeedState::Unsupported {
                    reason: "this port needs a folder of game files, not one file".into(),
                }
            } else if let Some(reason) = copy.and_then(|c| c.wrong.clone()) {
                NeedState::Wrong { reason }
            } else if let Some(copy) = copy.filter(|c| !c.path.is_empty() || c.yours == Some(true))
            {
                NeedState::Given {
                    path: copy.path.clone(),
                }
            } else if let Some(path) = already_saved(&target_dir, &setup, &wanted) {
                NeedState::Ready { path }
            } else {
                NeedState::Missing
            };
            out.push(Need {
                app_id: id.clone(),
                app_name: entry.name.clone(),
                installed: install.is_some(),
                consoles: entry.consoles.clone(),
                platform,
                required: setup.required != Some(false),
                setup,
                state,
                target_dir: target_dir.clone(),
            });
        }
    }
    Ok(out)
}

/// The copy folder Quiver uses for this console, else for all consoles
/// (`*`), else ROMFetcher's own folder for the platform (in Downloads,
/// where Quiver also looks).
fn target_dir(
    qsettings: &QuiverSettings,
    consoles: &[String],
    platform: Platform,
    settings: &Settings,
) -> PathBuf {
    let folder = consoles
        .iter()
        .find_map(|c| qsettings.copy_folders.get(c))
        .or_else(|| qsettings.copy_folders.get("*"))
        .and_then(|list| list.first());
    match folder {
        Some(dir) => dir.join(sanitize_file_name(platform.name())),
        None => settings.target_dir(platform),
    }
}

fn wanted_for(setup: &SetupFile, platform: Platform) -> Wanted {
    let mut w = Wanted {
        extensions: setup.extensions.clone().unwrap_or_default(),
        n64: platform.0 == "n64",
        ..Wanted::default()
    };
    for dump in &setup.accepted {
        match dump.algo.to_ascii_lowercase().as_str() {
            "sha1" => w.sha1.push(dump.value.to_ascii_lowercase()),
            "sha256" => w.sha256.push(dump.value.to_ascii_lowercase()),
            _ => {}
        }
    }
    for crc in setup.crc32.iter().flatten() {
        w.crc32.push(crc.value.to_ascii_lowercase());
    }
    w
}

/// A file that ROMFetcher saved before and that still matches.
fn already_saved(dir: &Path, setup: &SetupFile, wanted: &Wanted) -> Option<PathBuf> {
    if wanted.is_empty() {
        return None;
    }
    for name in candidate_names(setup) {
        for ext in setup.extensions.iter().flatten() {
            let path = dir.join(format!("{}.{ext}", unpack_stem(&name)));
            if path.exists()
                && let Ok(Some(_)) = unpack::find_match(&path, wanted, MAX_ROM_SIZE)
            {
                return Some(path);
            }
        }
    }
    // Also any file in the folder (names can differ).
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_file()
            && let Ok(Some(_)) = unpack::find_match(&path, wanted, MAX_ROM_SIZE)
        {
            return Some(path);
        }
    }
    None
}

fn unpack_stem(name: &str) -> &str {
    crate::naming::strip_extension(name)
}

/// Dump labels that look like file names, such as `GoldenEye 007 (USA).z64`.
fn candidate_names(setup: &SetupFile) -> Vec<String> {
    let mut names: Vec<String> = setup
        .accepted
        .iter()
        .filter_map(|d| d.label.clone())
        .chain(setup.crc32.iter().flatten().filter_map(|c| c.label.clone()))
        .filter(|l| l.contains('('))
        .collect();
    names.dedup();
    names
}

/// Regions and revisions named in dump labels such as `USA 1.2`.
fn label_regions(setup: &SetupFile) -> Vec<Region> {
    let mut regions = Vec::new();
    for label in setup.accepted.iter().filter_map(|d| d.label.as_deref()) {
        let parsed = parse_name(label);
        regions.extend(parsed.regions);
        for word in label.split([' ', ',', '(', ')']) {
            if let Some(r) = Region::parse(word)
                && word.len() > 1
            {
                regions.push(r);
            }
        }
    }
    regions.sort();
    regions.dedup();
    regions
}

/// A search text from the setup file's label: `GoldenEye 007 USA ROM` gives
/// `GoldenEye 007`.
fn title_query(setup: &SetupFile, app_name: &str) -> Vec<String> {
    let cleaned: Vec<&str> = setup
        .label
        .split_whitespace()
        .filter(|w| {
            let l = w.to_ascii_lowercase();
            !matches!(
                l.as_str(),
                "rom"
                    | "iso"
                    | "disc"
                    | "image"
                    | "copy"
                    | "dump"
                    | "file"
                    | "game"
                    | "your"
                    | "own"
            ) && Region::parse(w).is_none_or(|_| w.len() <= 1)
        })
        .collect();
    let mut queries = vec![cleaned.join(" ")];
    if !app_name.is_empty() && !queries.contains(&app_name.to_string()) {
        queries.push(app_name.to_string());
    }
    queries.retain(|q| !q.trim().is_empty());
    queries
}

// --- Getting a file ---

#[derive(Debug, Serialize)]
pub struct Fetched {
    pub path: PathBuf,
    pub checksum: String,
    pub from: String,
}

/// Messages while ROMFetcher works on one need.
pub enum Step<'a> {
    Trying {
        candidate: &'a str,
        index: usize,
        total: usize,
    },
    Bytes {
        done: u64,
        total: Option<u64>,
    },
    NoMatch {
        candidate: &'a str,
    },
}

/// Find, download, check and save the file for one need.
pub fn fetch(
    need: &Need,
    engine: &Engine,
    settings: &Settings,
    staging: &Path,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(Step),
) -> anyhow::Result<Fetched> {
    let wanted = wanted_for(&need.setup, need.platform);
    if wanted.is_empty() {
        anyhow::bail!(
            "Quiver lists no checksum for \"{}\", so ROMFetcher cannot check a file. Choose the file in Quiver.",
            need.setup.label
        );
    }
    let candidates = candidates(need, engine, settings)?;
    if candidates.is_empty() {
        anyhow::bail!("no file for \"{}\" on archive.org", need.setup.label);
    }
    std::fs::create_dir_all(staging)?;
    let total = candidates.len();
    let mut problems: Vec<String> = Vec::new();
    for (index, entry) in candidates.iter().enumerate() {
        report(Step::Trying {
            candidate: &entry.name,
            index,
            total,
        });
        let outcome = download(entry, staging, true, cancel, &mut |done, total| {
            report(Step::Bytes { done, total })
        });
        let path = match outcome {
            Ok(Outcome::Saved { path, .. }) => path,
            Ok(Outcome::Cancelled) => anyhow::bail!("cancelled"),
            Err(e) => {
                report(Step::NoMatch {
                    candidate: &entry.name,
                });
                problems.push(format!("{}: {e:#}", entry.name));
                continue;
            }
        };
        let found = unpack::find_match(&path, &wanted, MAX_ROM_SIZE);
        let _ = std::fs::remove_file(&path);
        match found {
            Ok(Some(m)) => {
                let saved = unpack::save(&need.target_dir, &m.name, &m.data)?;
                return Ok(Fetched {
                    path: saved,
                    checksum: m.checksum,
                    from: entry.page_url.clone(),
                });
            }
            _ => report(Step::NoMatch {
                candidate: &entry.name,
            }),
        }
    }
    let detail = if problems.is_empty() {
        String::new()
    } else {
        format!(" ({})", problems.join("; "))
    };
    anyhow::bail!(
        "none of the {total} files on archive.org matched Quiver's checksums for \"{}\"{detail}",
        need.setup.label
    )
}

/// Files to try, best first: exact No-Intro names from the dump labels,
/// then title search on the port's platform, preferred regions first.
fn candidates(need: &Need, engine: &Engine, settings: &Settings) -> anyhow::Result<Vec<RomEntry>> {
    let mut out: Vec<RomEntry> = Vec::new();
    let push = |e: RomEntry, out: &mut Vec<RomEntry>| {
        if matches!(e.fetch, Fetch::Direct { .. })
            && !out
                .iter()
                .any(|o| o.page_url == e.page_url && o.name == e.name)
        {
            out.push(e);
        }
    };
    for name in candidate_names(&need.setup) {
        for e in engine.archive.find_by_name(&name)? {
            if need.platform == Platform::UNKNOWN || e.platform == need.platform {
                push(e, &mut out);
            }
        }
    }
    let regions = label_regions(&need.setup);
    let mut ranking = settings.clone();
    if !regions.is_empty() {
        let mut order = regions.clone();
        order.extend(
            settings
                .region_priority
                .iter()
                .filter(|r| !regions.contains(r)),
        );
        ranking.region_priority = order;
    }
    ranking.group_versions = true;
    for query in title_query(&need.setup, &need.app_name) {
        let rows: Vec<RomEntry> = engine
            .archive
            .search(&query)?
            .into_iter()
            .filter(|e| need.platform == Platform::UNKNOWN || e.platform == need.platform)
            .collect();
        for group in group_results(&query, rows, &ranking).into_iter().take(2) {
            for version in group.versions {
                for part in version.parts {
                    if let Some(e) = part.downloadable() {
                        push(e.clone(), &mut out);
                    }
                }
            }
        }
        if out.len() >= MAX_CANDIDATES {
            break;
        }
    }
    out.truncate(MAX_CANDIDATES);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(label: &str, accepted: &[(&str, &str)]) -> SetupFile {
        SetupFile {
            id: "x".into(),
            label: label.into(),
            prompt: None,
            required: None,
            kind: None,
            extensions: Some(vec!["z64".into()]),
            accepted: accepted
                .iter()
                .map(|(v, l)| SetupDump {
                    algo: "sha1".into(),
                    value: (*v).into(),
                    label: Some((*l).into()),
                })
                .collect(),
            crc32: None,
        }
    }

    #[test]
    fn builds_queries_and_names_from_labels() {
        let s = setup(
            "GoldenEye 007 USA ROM",
            &[("abc", "GoldenEye 007 (USA).z64")],
        );
        assert_eq!(title_query(&s, "GoldenEye 007")[0], "GoldenEye 007");
        assert_eq!(candidate_names(&s), vec!["GoldenEye 007 (USA).z64"]);
        assert_eq!(label_regions(&s), vec![Region::Usa]);

        let s = setup("Ocarina of Time ROM", &[("a", "USA 1.0"), ("b", "USA 1.2")]);
        assert_eq!(
            title_query(&s, "The Legend of Zelda: Ocarina of Time")[0],
            "Ocarina of Time"
        );
        assert!(candidate_names(&s).is_empty());
        assert_eq!(label_regions(&s), vec![Region::Usa]);
    }

    #[test]
    fn reads_quiver_files() {
        let dir = tempfile::tempdir().unwrap();
        let q = dir.path();
        std::fs::write(
            q.join("catalog.json"),
            r#"{"app1":{"name":"GoldenEye 007","consoles":["n64"],"launcher":{"setupFiles":[
                {"id":"baserom-u","label":"GoldenEye 007 USA ROM","extensions":["z64"],
                 "accepted":[{"algo":"sha1","value":"abe01e4aeb03","label":"GoldenEye 007 (USA).z64"}]}]}},
               "app2":{"name":"Halo","consoles":["og xbox"],"launcher":{"setupFiles":[]}}}"#,
        )
        .unwrap();
        std::fs::write(q.join("library.json"), r#"[{"id":"app1"},{"id":"app2"}]"#).unwrap();
        std::fs::write(q.join("installs.json"), r#"{"app1":{"copies":{}}}"#).unwrap();
        std::fs::write(
            q.join("settings.json"),
            r#"{"copyFolders":{"*":["/roms"]}}"#,
        )
        .unwrap();
        let needs = needs(q, &Settings::default()).unwrap();
        assert_eq!(needs.len(), 1);
        assert_eq!(needs[0].platform.0, "n64");
        assert_eq!(needs[0].state, NeedState::Missing);
        assert!(needs[0].installed);
        assert_eq!(
            needs[0].target_dir,
            PathBuf::from("/roms").join("Nintendo 64")
        );
    }
}
