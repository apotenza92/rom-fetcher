//! Downloads with progress, cancel, checksum checks and safe file names.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, bail};
use sha1::{Digest, Sha1};

use crate::http;
use crate::model::{Fetch, RomEntry};
use crate::settings::sanitize_file_name;
use crate::sources::{archive_login, internet_archive, planetemu, vimm};

/// The connection stopped before the file was complete. A new try can work.
#[derive(Debug)]
pub struct Interrupted(pub String);

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Interrupted {}

#[derive(Debug)]
pub enum Outcome {
    /// The saved files (one for each disc on some sites), and whether the
    /// checksum was correct.
    Saved(Vec<(PathBuf, bool)>),
    Cancelled,
}

/// Download `entry` into `dir`. `progress` gets (bytes done, bytes total).
///
/// The file grows as `<name>.part` and gets its final name when it is
/// complete. When a `.part` file from an earlier try exists, the download
/// asks the site for the missing bytes only (an HTTP Range request). A site
/// that does not support ranges sends the whole file again.
pub fn download(
    entry: &RomEntry,
    dir: &Path,
    verify: bool,
    control: &Control,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Outcome> {
    let client = http::download_client();
    let (requests, total) = match &entry.fetch {
        Fetch::Direct { url } => (vec![client.get(url)], None),
        Fetch::PlanetEmuForm { page_url, .. } => {
            let page = http::check(client.get(page_url).send()?)?.text()?;
            let (rom_id, _) = planetemu::parse_download_form(&page)
                .context("the Planet Emulation page has no download form")?;
            let request = client
                .post(format!("{}/download/rom", planetemu::BASE))
                .header(reqwest::header::REFERER, page_url)
                .form(&[("id", rom_id)]);
            (vec![request], None)
        }
        Fetch::VimmForm { page_url } => {
            let prepared = vimm::prepare_download(page_url)?;
            (prepared.requests(&client), prepared.total())
        }
        Fetch::Browser { reason } => bail!("{reason} Open the page in the browser."),
    };
    std::fs::create_dir_all(dir)
        .with_context(|| format!("could not make the folder {}", dir.display()))?;
    let single = requests.len() == 1;
    let mut saved = Vec::new();
    let mut offset = 0u64;
    for (i, request) in requests.into_iter().enumerate() {
        let part = part_path(dir, entry, (!single).then_some(i));
        let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let request = if have > 0 {
            request.header(reqwest::header::RANGE, format!("bytes={have}-"))
        } else {
            request
        };
        let response = request.send()?;
        check_archive_login(&response)?;
        let step = save_response(
            response,
            entry,
            dir,
            &part,
            have,
            verify && single,
            control,
            &mut |done, part_total| progress(offset + done, total.or(part_total)),
        )?;
        match step {
            Some((path, verified, bytes)) => {
                offset += bytes;
                saved.push((path, verified));
            }
            None => return Ok(Outcome::Cancelled),
        }
    }
    Ok(Outcome::Saved(saved))
}

/// archive.org refuses a set that needs a login with 401 or 403. Explain
/// what to do, in place of the plain HTTP status.
fn check_archive_login(response: &reqwest::blocking::Response) -> anyhow::Result<()> {
    let refused = matches!(response.status().as_u16(), 401 | 403);
    let archive = response
        .url()
        .host_str()
        .is_some_and(|h| h == "archive.org" || h.ends_with(".archive.org"));
    if refused && archive {
        if archive_login::signed_in() {
            bail!("archive.org refused the sign-in. Sign in to archive.org again.");
        }
        bail!("{}", internet_archive::LOGIN_NEEDED);
    }
    Ok(())
}

/// How a caller stops a download.
#[derive(Debug, Default)]
pub struct Control {
    /// Set to stop the download.
    pub cancel: AtomicBool,
    /// Keep the partial file when the download stops (a pause), so that the
    /// next try continues it. Without it, a stop deletes the partial file.
    pub keep_partial: AtomicBool,
}

impl Control {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// The partial file of `entry`. Its name does not depend on the answer of the
/// site, so that a new try finds it.
fn part_path(dir: &Path, entry: &RomEntry, index: Option<usize>) -> PathBuf {
    let base = part_base(entry);
    match index {
        None => dir.join(format!("{base}.part")),
        Some(i) => dir.join(format!("{base}.{}.part", i + 1)),
    }
}

fn part_base(entry: &RomEntry) -> String {
    sanitize_file_name(
        &entry
            .file_name
            .clone()
            .unwrap_or_else(|| format!("{}.bin", entry.name)),
    )
}

/// Delete the partial files of `version`, for a download that was cancelled.
pub fn discard_partials(
    version: &crate::group::Version,
    settings: &crate::settings::Settings,
    dir_override: Option<&Path>,
) {
    for part in &version.parts {
        let Some(entry) = part.downloadable() else {
            continue;
        };
        let dir = dir_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| settings.target_dir(entry.platform));
        let base = part_base(entry);
        let Ok(list) = std::fs::read_dir(&dir) else {
            continue;
        };
        for file in list.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let ours = name == format!("{base}.part")
                || name
                    .strip_prefix(&format!("{base}."))
                    .and_then(|rest| rest.strip_suffix(".part"))
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if ours {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

/// The first byte of a `Content-Range: bytes 100-199/200` answer.
fn range_start(response: &reqwest::blocking::Response) -> Option<u64> {
    let value = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?;
    value
        .trim()
        .strip_prefix("bytes ")?
        .split('-')
        .next()?
        .trim()
        .parse()
        .ok()
}

/// Save one response into `dir`, through the partial file `part` that holds
/// `have` bytes from an earlier try. Gives the path, whether the checksum was
/// correct and the bytes; `None` when the download was cancelled.
#[allow(clippy::too_many_arguments)]
fn save_response(
    response: reqwest::blocking::Response,
    entry: &RomEntry,
    dir: &Path,
    part: &Path,
    have: u64,
    verify: bool,
    control: &Control,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Option<(PathBuf, bool, u64)>> {
    if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        // The partial file does not fit the file on the site: start again.
        let _ = std::fs::remove_file(part);
        return Err(Interrupted(
            "the partial file did not match, so the download starts again".into(),
        )
        .into());
    }
    let mut response = http::check(response)?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    if content_type.starts_with("text/html") {
        bail!("the site sent a web page, not a file (a login or a human check can be necessary)");
    }

    let file_name = header_file_name(&response)
        .or_else(|| entry.file_name.clone())
        .unwrap_or_else(|| format!("{}.bin", entry.name));
    let file_name = sanitize_file_name(&file_name);

    let resumed = have > 0
        && response.status() == reqwest::StatusCode::PARTIAL_CONTENT
        && range_start(&response) == Some(have);
    let start = if resumed { have } else { 0 };
    let total = match response.content_length() {
        Some(len) => Some(start + len),
        None => entry.size,
    };
    let mut crc = crc32fast::Hasher::new();
    let mut sha = Sha1::new();
    let mut file = if resumed {
        if verify {
            // The checksum covers the whole file: read the bytes from the
            // earlier try first.
            let mut old = std::fs::File::open(part)?;
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = old.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                crc.update(&buf[..n]);
                sha.update(&buf[..n]);
            }
        }
        std::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .with_context(|| format!("could not write {}", part.display()))?
    } else {
        std::fs::File::create(part)
            .with_context(|| format!("could not write {}", part.display()))?
    };
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = start;
    progress(done, total);
    loop {
        if control.cancelled() {
            drop(file);
            if !control.keep_partial.load(Ordering::Relaxed) {
                let _ = std::fs::remove_file(part);
            }
            return Ok(None);
        }
        let n = match response.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                // Keep the partial file: the next try continues it.
                let _ = file.sync_all();
                return Err(anyhow::Error::new(Interrupted(format!(
                    "the download stopped: {e}"
                ))));
            }
        };
        file.write_all(&buf[..n])?;
        if verify {
            crc.update(&buf[..n]);
            sha.update(&buf[..n]);
        }
        done += n as u64;
        progress(done, total);
    }
    file.sync_all()?;
    drop(file);

    if let Some(expected) = total
        && done != expected
        && response.content_length().is_some()
    {
        if done > expected {
            let _ = std::fs::remove_file(part);
        }
        return Err(Interrupted(format!(
            "the download is incomplete ({done} of {expected} bytes)"
        ))
        .into());
    }

    let mut verified = false;
    if verify && !entry.hashes.is_empty() {
        let crc_hex = format!("{:08x}", crc.finalize());
        let sha_hex = format!("{:x}", sha.finalize());
        let crc_ok = entry
            .hashes
            .crc32
            .as_deref()
            .map(|e| e.eq_ignore_ascii_case(&crc_hex));
        let sha_ok = entry
            .hashes
            .sha1
            .as_deref()
            .map(|e| e.eq_ignore_ascii_case(&sha_hex));
        if crc_ok == Some(false) || sha_ok == Some(false) {
            let _ = std::fs::remove_file(part);
            bail!("the checksum of the downloaded file is not correct; the file was deleted");
        }
        verified = crc_ok == Some(true) || sha_ok == Some(true);
    }

    let final_path = free_path(dir, &file_name);
    std::fs::rename(part, &final_path)?;
    Ok(Some((final_path, verified, done)))
}

/// Download every part (disc) of a version into its platform folder.
/// `progress` gets (part index, bytes done, bytes total).
pub fn download_version(
    version: &crate::group::Version,
    settings: &crate::settings::Settings,
    dir_override: Option<&Path>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, u64, Option<u64>),
) -> anyhow::Result<VersionOutcome> {
    let control = Control::default();
    // Forward the caller's cancel flag.
    let mut forward = |i: usize, d: u64, t: Option<u64>| {
        if cancel.load(Ordering::Relaxed) {
            control.cancel.store(true, Ordering::Relaxed);
        }
        progress(i, d, t)
    };
    if cancel.load(Ordering::Relaxed) {
        return Ok(VersionOutcome::Cancelled);
    }
    download_parts(
        version,
        settings,
        dir_override,
        0,
        &control,
        &mut forward,
        &mut |_| {},
    )
}

/// Download the parts (discs) of a version from part `first` on. Each saved
/// part goes to `saved` at once, so that a new try can skip it.
pub fn download_parts(
    version: &crate::group::Version,
    settings: &crate::settings::Settings,
    dir_override: Option<&Path>,
    first: usize,
    control: &Control,
    progress: &mut dyn FnMut(usize, u64, Option<u64>),
    saved: &mut dyn FnMut(SavedFile),
) -> anyhow::Result<VersionOutcome> {
    let mut files = Vec::new();
    for (i, part) in version.parts.iter().enumerate().skip(first) {
        let entry = match part.downloadable() {
            Some(e) => e,
            None => {
                let page = &part.best().page_url;
                bail!(
                    "{} cannot download this file itself. Open {page} in a browser.",
                    part.best().source.name()
                );
            }
        };
        let dir = dir_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| settings.target_dir(entry.platform));
        match download(
            entry,
            &dir,
            settings.verify_downloads,
            control,
            &mut |d, t| progress(i, d, t),
        )? {
            Outcome::Saved(list) => {
                for (path, verified) in list {
                    let file = SavedFile {
                        path,
                        verified,
                        source: entry.source,
                    };
                    saved(file.clone());
                    files.push(file);
                }
            }
            Outcome::Cancelled => return Ok(VersionOutcome::Cancelled),
        }
    }
    Ok(VersionOutcome::Saved(files))
}

/// Like [`download_version`], but a site that asks to wait and a connection
/// that stops get new tries, as in the download queue. A partial file
/// continues. `on_wait` gets the wait and the reason before each pause.
pub fn download_version_retrying(
    version: &crate::group::Version,
    settings: &crate::settings::Settings,
    dir_override: Option<&Path>,
    progress: &mut dyn FnMut(usize, u64, Option<u64>),
    on_wait: &mut dyn FnMut(std::time::Duration, String),
) -> anyhow::Result<VersionOutcome> {
    let control = Control::default();
    let mut files: Vec<SavedFile> = Vec::new();
    let mut tries = 0u32;
    loop {
        tries += 1;
        let first = files.len();
        let result = download_parts(
            version,
            settings,
            dir_override,
            first,
            &control,
            progress,
            &mut |f| files.push(f),
        );
        match result {
            Ok(VersionOutcome::Saved(_)) => return Ok(VersionOutcome::Saved(files)),
            Ok(VersionOutcome::Cancelled) => return Ok(VersionOutcome::Cancelled),
            Err(e) => {
                let retry = crate::queue::classify(&e);
                match crate::queue::retry_delay(&retry, tries) {
                    Some(wait) => {
                        on_wait(wait, format!("{e:#}"));
                        std::thread::sleep(wait);
                    }
                    None => return Err(e),
                }
            }
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SavedFile {
    pub path: PathBuf,
    pub verified: bool,
    pub source: crate::model::SourceId,
}

#[derive(Debug)]
pub enum VersionOutcome {
    Saved(Vec<SavedFile>),
    Cancelled,
}

fn header_file_name(response: &reqwest::blocking::Response) -> Option<String> {
    let value = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)?
        .to_str()
        .ok()?;
    content_disposition_name(value)
}

fn content_disposition_name(value: &str) -> Option<String> {
    for part in value.split(';').map(str::trim) {
        if let Some(encoded) = part.strip_prefix("filename*=UTF-8''") {
            return percent_encoding::percent_decode_str(encoded)
                .decode_utf8()
                .ok()
                .map(|s| s.into_owned());
        }
    }
    value
        .split(';')
        .map(str::trim)
        .find_map(|p| p.strip_prefix("filename="))
        .map(|n| n.trim_matches('"').to_string())
        .filter(|n| !n.is_empty())
}

/// `name.zip`, or `name (1).zip` when the first one is taken.
fn free_path(dir: &Path, file_name: &str) -> PathBuf {
    let first = dir.join(file_name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match file_name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (file_name.to_string(), String::new()),
    };
    (1..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_content_disposition() {
        assert_eq!(
            content_disposition_name(r#"attachment; filename="Zelda (1991)(fr).zip""#).as_deref(),
            Some("Zelda (1991)(fr).zip")
        );
        assert_eq!(
            content_disposition_name("attachment; filename*=UTF-8''Pok%C3%A9mon.zip").as_deref(),
            Some("Pokémon.zip")
        );
    }

    /// The first answer stops after 3 of 6 bytes. The second try asks for
    /// the rest only, and the file is complete.
    #[test]
    fn a_stopped_download_continues_from_the_partial_file() {
        use std::io::{BufRead, BufReader};
        use std::sync::{Arc, Mutex};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let ranges = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen = ranges.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let mut range = None;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range:") {
                        range = Some(v.trim().to_string());
                    }
                }
                let first = seen.lock().unwrap().is_empty();
                seen.lock().unwrap().push(range.clone());
                let reply: &[u8] = if first {
                    // Promise 6 bytes, send 3, then close.
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabc"
                } else if range.as_deref() == Some("bytes=3-") {
                    b"HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\nConnection: close\r\n\r\ndef"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef"
                };
                let _ = stream.write_all(reply);
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let url = format!("http://127.0.0.1:{port}/game.bin");
        let entry = RomEntry {
            source: crate::model::SourceId::InternetArchive,
            platform: crate::platform::Platform::UNKNOWN,
            name: "Game".into(),
            file_name: Some("game.bin".into()),
            parsed: Default::default(),
            size: None,
            hashes: Default::default(),
            page_url: url.clone(),
            fetch: Fetch::Direct { url },
            collection: None,
        };
        let control = Control::default();
        let error = download(&entry, dir.path(), true, &control, &mut |_, _| {}).unwrap_err();
        assert!(error.downcast_ref::<Interrupted>().is_some(), "{error:#}");
        assert_eq!(
            std::fs::read(dir.path().join("game.bin.part")).unwrap(),
            b"abc"
        );

        let outcome = download(&entry, dir.path(), true, &control, &mut |_, _| {}).unwrap();
        let Outcome::Saved(files) = outcome else {
            panic!("the download was cancelled")
        };
        assert_eq!(std::fs::read(&files[0].0).unwrap(), b"abcdef");
        assert!(!dir.path().join("game.bin.part").exists());
        assert_eq!(
            *ranges.lock().unwrap(),
            vec![None, Some("bytes=3-".to_string())]
        );
    }

    #[test]
    fn free_path_does_not_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.zip"), b"x").unwrap();
        assert_eq!(free_path(dir.path(), "a.zip"), dir.path().join("a (1).zip"));
        assert_eq!(free_path(dir.path(), "b.zip"), dir.path().join("b.zip"));
    }
}
