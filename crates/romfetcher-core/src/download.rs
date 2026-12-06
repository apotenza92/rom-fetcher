//! Downloads with progress, cancel, checksum checks and safe file names.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, bail};
use sha1::{Digest, Sha1};

use crate::http;
use crate::model::{Fetch, RomEntry};
use crate::settings::sanitize_file_name;
use crate::sources::{planetemu, vimm};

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
pub fn download(
    entry: &RomEntry,
    dir: &Path,
    verify: bool,
    cancel: &AtomicBool,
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
    let single = requests.len() == 1;
    let mut saved = Vec::new();
    let mut offset = 0u64;
    for request in requests {
        let response = request.send()?;
        let step = save_response(
            response,
            entry,
            dir,
            verify && single,
            cancel,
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

/// Save one response into `dir`. Gives the path, whether the checksum was
/// correct and the bytes; `None` when the download was cancelled.
fn save_response(
    response: reqwest::blocking::Response,
    entry: &RomEntry,
    dir: &Path,
    verify: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<Option<(PathBuf, bool, u64)>> {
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
    std::fs::create_dir_all(dir)
        .with_context(|| format!("could not make the folder {}", dir.display()))?;
    let final_path = free_path(dir, &file_name);
    let part_path = final_path.with_file_name(format!(
        "{}.part",
        final_path.file_name().unwrap().to_string_lossy()
    ));

    let total = response.content_length().or(entry.size);
    let mut file = std::fs::File::create(&part_path)
        .with_context(|| format!("could not write {}", part_path.display()))?;
    let mut crc = crc32fast::Hasher::new();
    let mut sha = Sha1::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    progress(0, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part_path);
            return Ok(None);
        }
        let n = match response.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&part_path);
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
        let _ = std::fs::remove_file(&part_path);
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
            let _ = std::fs::remove_file(&part_path);
            bail!("the checksum of the downloaded file is not correct; the file was deleted");
        }
        verified = crc_ok == Some(true) || sha_ok == Some(true);
    }

    std::fs::rename(&part_path, &final_path)?;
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
    let mut saved = Vec::new();
    for (i, part) in version.parts.iter().enumerate() {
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
            cancel,
            &mut |d, t| progress(i, d, t),
        )? {
            Outcome::Saved(files) => {
                saved.extend(files.into_iter().map(|(path, verified)| SavedFile {
                    path,
                    verified,
                    source: entry.source,
                }))
            }
            Outcome::Cancelled => return Ok(VersionOutcome::Cancelled),
        }
    }
    Ok(VersionOutcome::Saved(saved))
}

#[derive(Debug, Clone, serde::Serialize)]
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

    #[test]
    fn free_path_does_not_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.zip"), b"x").unwrap();
        assert_eq!(free_path(dir.path(), "a.zip"), dir.path().join("a (1).zip"));
        assert_eq!(free_path(dir.path(), "b.zip"), dir.path().join("b.zip"));
    }
}
