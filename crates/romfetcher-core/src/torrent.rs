//! Torrents found through Prowlarr: save their .torrent file, list their
//! files, download them with the built-in client, open them in the system's
//! torrent app, or send them to Prowlarr's download client.
//!
//! The built-in client (librqbit) can download one file from a pack, so
//! ROMFetcher can get a single game from a full No-Intro set.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Session, SessionOptions};
use serde::Serialize;

use crate::settings::{TorrentAction, TorrentSettings, sanitize_file_name};
use crate::sources::prowlarr::{Prowlarr, Resolved, TorrentLink, resolve};

/// How long to wait for a magnet link's file list from peers.
const METADATA_TIMEOUT: Duration = Duration::from_secs(120);
/// Give up when no data arrives for this long.
const STALL_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Serialize)]
pub struct TorrentFile {
    pub index: usize,
    /// The path inside the torrent, with `/` between folders.
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TorrentContents {
    pub name: String,
    pub info_hash: String,
    pub total_size: u64,
    pub files: Vec<TorrentFile>,
}

impl TorrentContents {
    /// The file name without folders.
    pub fn file_name(file: &TorrentFile) -> &str {
        file.path.rsplit('/').next().unwrap_or(&file.path)
    }
}

/// What happened to a torrent.
#[derive(Debug, Serialize)]
#[serde(tag = "result", rename_all = "kebab-case")]
pub enum TorrentOutcome {
    /// The .torrent file is saved. `from_peers` is true when the site gave
    /// only a magnet link and peers sent the metadata.
    Saved {
        path: PathBuf,
        from_peers: bool,
    },
    Downloaded {
        files: Vec<PathBuf>,
    },
    Opened {
        app: Option<String>,
    },
    SentToProwlarr,
    Cancelled,
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("could not start the torrent runtime")
}

async fn session(output: &Path, settings: &TorrentSettings) -> anyhow::Result<Arc<Session>> {
    let opts = SessionOptions {
        dht: Some(librqbit::DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }),
        bind_device_name: settings.bind_interface.clone(),
        persistence: None,
        // No incoming connections: no open port and no firewall prompt.
        listen: None,
        ..Default::default()
    };
    Session::new_with_opts(output.to_path_buf(), opts).await
}

fn add_spec(resolved: &Resolved) -> AddTorrent<'static> {
    match resolved {
        Resolved::Magnet(m) => AddTorrent::from_url(m.clone()),
        Resolved::File(bytes) => AddTorrent::from_bytes(bytes.clone()),
    }
}

/// Read a torrent's file list. For a magnet link this asks peers for the
/// metadata, which can take a minute.
pub fn list_files(
    prowlarr: Option<&Prowlarr>,
    link: &TorrentLink,
    settings: &TorrentSettings,
    scratch: &Path,
) -> anyhow::Result<TorrentContents> {
    let resolved = resolve(link, prowlarr)?;
    let list = metadata(&resolved, settings, scratch)?;
    {
        let mut files = Vec::new();
        let mut total = 0;
        for (index, f) in list.info.iter_file_details().enumerate() {
            if f.attrs().padding {
                continue;
            }
            total += f.len;
            files.push(TorrentFile {
                index,
                path: f.filename.to_vec().join("/"),
                size: f.len,
            });
        }
        Ok(TorrentContents {
            name: list
                .info
                .name()
                .map(|n| n.into_owned())
                .unwrap_or_else(|| "torrent".into()),
            info_hash: list.info_hash.as_string(),
            total_size: total,
            files,
        })
    }
}

/// Get a torrent's metadata (its file list), but none of its content. For a
/// magnet link this asks peers, which can take a minute.
fn metadata(
    resolved: &Resolved,
    settings: &TorrentSettings,
    scratch: &Path,
) -> anyhow::Result<librqbit::ListOnlyResponse> {
    std::fs::create_dir_all(scratch)?;
    let rt = runtime()?;
    rt.block_on(async {
        let session = session(scratch, settings).await?;
        let add = session.add_torrent(
            add_spec(resolved),
            Some(AddTorrentOptions {
                list_only: true,
                ..Default::default()
            }),
        );
        let response = tokio::time::timeout(METADATA_TIMEOUT, add).await;
        session.stop().await;
        match response.context("no peer sent the torrent's file list in time")?? {
            AddTorrentResponse::ListOnly(list) => Ok(list),
            _ => anyhow::bail!("the torrent client did not return a file list"),
        }
    })
}

/// Save the torrent's .torrent file in `dir`. No game data downloads. When
/// the site gives only a magnet link, peers send the metadata, and
/// ROMFetcher writes the .torrent file from it.
pub fn save_file(
    prowlarr: Option<&Prowlarr>,
    link: &TorrentLink,
    name: &str,
    dir: &Path,
    settings: &TorrentSettings,
    scratch: &Path,
) -> anyhow::Result<TorrentOutcome> {
    let resolved = resolve(link, prowlarr)?;
    let (bytes, from_peers) = match &resolved {
        Resolved::File(bytes) => (bytes.clone(), false),
        Resolved::Magnet(_) => (
            metadata(&resolved, settings, scratch)?
                .torrent_bytes
                .to_vec(),
            true,
        ),
    };
    std::fs::create_dir_all(dir)?;
    let path = free_path(&dir.join(format!("{}.torrent", sanitize_file_name(name))));
    std::fs::write(&path, &bytes).with_context(|| format!("could not save {}", path.display()))?;
    Ok(TorrentOutcome::Saved { path, from_peers })
}

/// Download a torrent with the built-in client.
///
/// With `only`, only those file indexes are downloaded and they are saved
/// directly in `dir`. Without it, the whole torrent is saved in `dir` (in a
/// folder named after the torrent when it has more than one file).
pub fn download(
    prowlarr: Option<&Prowlarr>,
    link: &TorrentLink,
    only: Option<Vec<usize>>,
    dir: &Path,
    staging: &Path,
    settings: &TorrentSettings,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> anyhow::Result<TorrentOutcome> {
    let resolved = resolve(link, prowlarr)?;
    let work = staging.join(format!(
        "t{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&work)?;
    let rt = runtime()?;
    let result = rt.block_on(async {
        let session = session(&work, settings).await?;
        let add = session.add_torrent(
            add_spec(&resolved),
            Some(AddTorrentOptions {
                only_files: only.clone(),
                output_folder: Some(work.to_string_lossy().into_owned()),
                overwrite: true,
                ..Default::default()
            }),
        );
        let response = tokio::time::timeout(METADATA_TIMEOUT, add)
            .await
            .context("no peer sent the torrent's file list in time")??;
        let handle = response
            .into_handle()
            .context("the torrent client did not start the torrent")?;
        let mut last_bytes = 0;
        let mut last_change = Instant::now();
        let outcome = loop {
            if cancel.load(Ordering::Relaxed) {
                break Ok(false);
            }
            let stats = handle.stats();
            if let Some(e) = &stats.error {
                break Err(anyhow::anyhow!("torrent error: {e}"));
            }
            progress(stats.progress_bytes, stats.total_bytes);
            if stats.finished {
                break Ok(true);
            }
            if stats.progress_bytes != last_bytes {
                last_bytes = stats.progress_bytes;
                last_change = Instant::now();
            } else if last_change.elapsed() > STALL_TIMEOUT {
                break Err(anyhow::anyhow!(
                    "no data for {} minutes: the torrent has no active seeders",
                    STALL_TIMEOUT.as_secs() / 60
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        // Collect the file list before the session closes.
        let files: Vec<(usize, PathBuf)> = handle
            .with_metadata(|m| {
                m.info
                    .iter_file_details()
                    .enumerate()
                    .map(|(i, f)| (i, f.filename.to_pathbuf()))
                    .collect()
            })
            .unwrap_or_default();
        let name = handle.name();
        session.stop().await;
        drop(handle);
        outcome.map(|done| (done, files, name))
    });
    drop(rt);
    let (done, files, name) = match result {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&work);
            return Err(e);
        }
    };
    if !done {
        let _ = std::fs::remove_dir_all(&work);
        return Ok(TorrentOutcome::Cancelled);
    }
    std::fs::create_dir_all(dir)?;
    let mut saved = Vec::new();
    match &only {
        Some(indexes) => {
            for (i, rel) in files.iter().filter(|(i, _)| indexes.contains(i)) {
                let _ = i;
                let src = work.join(rel);
                let file_name = rel
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into());
                let dest = free_path(&dir.join(sanitize_file_name(&file_name)));
                move_file(&src, &dest)?;
                saved.push(dest);
            }
        }
        None => {
            let base = if files.len() > 1 {
                free_path(&dir.join(sanitize_file_name(name.as_deref().unwrap_or("torrent"))))
            } else {
                dir.to_path_buf()
            };
            for (_, rel) in &files {
                let src = work.join(rel);
                if !src.exists() {
                    continue;
                }
                let dest = if files.len() > 1 {
                    base.join(rel)
                } else {
                    free_path(&base.join(rel))
                };
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                move_file(&src, &dest)?;
                saved.push(dest);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    Ok(TorrentOutcome::Downloaded { files: saved })
}

fn move_file(src: &Path, dest: &Path) -> anyhow::Result<()> {
    if std::fs::rename(src, dest).is_err() {
        // Another drive: copy, then delete.
        std::fs::copy(src, dest).with_context(|| format!("could not save {}", dest.display()))?;
        let _ = std::fs::remove_file(src);
    }
    Ok(())
}

fn free_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("a free name exists")
}

/// The app that opens magnet links, when ROMFetcher can find it.
pub fn handler() -> Option<String> {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("reg")
            .args(["query", r"HKCR\magnet\shell\open\command", "/ve"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.contains("REG_"))?;
        let command = line.split("REG_").nth(1)?.split_once(' ')?.1.trim();
        let exe = command
            .trim_start_matches('"')
            .split(['"'])
            .next()
            .unwrap_or(command);
        Path::new(exe)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }
    #[cfg(target_os = "linux")]
    {
        let out = std::process::Command::new("xdg-mime")
            .args(["query", "default", "x-scheme-handler/magnet"])
            .output()
            .ok()?;
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!name.is_empty()).then(|| name.trim_end_matches(".desktop").to_string())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        // macOS: `open` reports an error when no app takes magnet links.
        None
    }
}

/// Open a magnet link or .torrent file in the system's torrent app.
pub fn open_in_app(
    prowlarr: Option<&Prowlarr>,
    link: &TorrentLink,
    cache: &Path,
    name: &str,
) -> anyhow::Result<TorrentOutcome> {
    let target = match resolve(link, prowlarr)? {
        Resolved::Magnet(m) => m,
        Resolved::File(bytes) => {
            let dir = cache.join("torrents");
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{}.torrent", sanitize_file_name(name)));
            std::fs::write(&path, bytes)?;
            path.to_string_lossy().into_owned()
        }
    };
    let app = handler();
    #[cfg(windows)]
    let status = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", &target])
        .status();
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg(&target).status();
    #[cfg(not(any(windows, target_os = "macos")))]
    let status = std::process::Command::new("xdg-open").arg(&target).status();
    let ok = status.map(|s| s.success()).unwrap_or(false);
    if !ok || (cfg!(any(windows, target_os = "linux")) && app.is_none()) {
        anyhow::bail!(
            "no torrent app is set up for magnet links. Install one (for example qBittorrent), or set torrent.action to file"
        );
    }
    Ok(TorrentOutcome::Opened { app })
}

/// Do the configured action with a torrent.
pub fn act(
    action: TorrentAction,
    prowlarr: Option<&Prowlarr>,
    link: &TorrentLink,
    name: &str,
    only: Option<Vec<usize>>,
    dir: &Path,
    cache: &Path,
    settings: &TorrentSettings,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> anyhow::Result<TorrentOutcome> {
    match action {
        TorrentAction::File => save_file(
            prowlarr,
            link,
            name,
            dir,
            settings,
            &cache.join("torrent-staging"),
        ),
        TorrentAction::Builtin => download(
            prowlarr,
            link,
            only,
            dir,
            &cache.join("torrent-staging"),
            settings,
            cancel,
            progress,
        ),
        TorrentAction::Open => open_in_app(prowlarr, link, cache, name),
        TorrentAction::Prowlarr => {
            prowlarr
                .context("sending to Prowlarr needs a Prowlarr search result")?
                .grab(link)?;
            Ok(TorrentOutcome::SentToProwlarr)
        }
    }
}

/// Find files in a torrent whose names match `pattern`: equal names first,
/// then names that contain all words of the pattern.
pub fn find_files<'a>(contents: &'a TorrentContents, pattern: &str) -> Vec<&'a TorrentFile> {
    let p = pattern.trim().to_lowercase();
    let exact: Vec<&TorrentFile> = contents
        .files
        .iter()
        .filter(|f| TorrentContents::file_name(f).to_lowercase() == p)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let stem = |s: &str| crate::naming::strip_extension(s).to_lowercase();
    let p_stem = stem(&p);
    let same_stem: Vec<&TorrentFile> = contents
        .files
        .iter()
        .filter(|f| stem(TorrentContents::file_name(f)) == p_stem)
        .collect();
    if !same_stem.is_empty() {
        return same_stem;
    }
    let words: Vec<String> = p
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    contents
        .files
        .iter()
        .filter(|f| {
            let name = f.path.to_lowercase();
            words.iter().all(|w| name.contains(w.as_str()))
        })
        .collect()
}
