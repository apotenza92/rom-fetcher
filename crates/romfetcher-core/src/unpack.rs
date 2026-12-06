//! Read the files inside a downloaded .zip or .7z, and find one whose
//! checksum is on a list.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use sha1::{Digest, Sha1};
use sha2::Sha256;

/// Checksums that a file must match. Values are lower-case hex.
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    pub sha1: Vec<String>,
    pub sha256: Vec<String>,
    pub crc32: Vec<String>,
    /// Allowed extensions without the dot; empty means any.
    pub extensions: Vec<String>,
    /// Nintendo 64 ROMs come in three byte orders; compare in big-endian
    /// (.z64) order as Quiver does.
    pub n64: bool,
}

impl Wanted {
    pub fn is_empty(&self) -> bool {
        self.sha1.is_empty() && self.sha256.is_empty() && self.crc32.is_empty()
    }

    fn extension_ok(&self, name: &str) -> bool {
        if self.extensions.is_empty() {
            return true;
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        // A wrong N64 extension is fine: Quiver reads the byte order itself.
        self.extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext))
            || (self.n64 && matches!(ext.as_str(), "z64" | "n64" | "v64"))
    }

    /// Return the checksum that matched, or `None`.
    pub fn matches(&self, data: &[u8]) -> Option<String> {
        let data = if self.n64 {
            to_big_endian(data)
        } else {
            data.to_vec()
        };
        let sha1 = format!("{:x}", Sha1::digest(&data));
        if self.sha1.iter().any(|w| w.eq_ignore_ascii_case(&sha1)) {
            return Some(format!("sha1:{sha1}"));
        }
        if !self.sha256.is_empty() {
            let sha256 = format!("{:x}", Sha256::digest(&data));
            if self.sha256.iter().any(|w| w.eq_ignore_ascii_case(&sha256)) {
                return Some(format!("sha256:{sha256}"));
            }
        }
        let crc = format!("{:08x}", crc32fast::hash(&data));
        if self.crc32.iter().any(|w| w.eq_ignore_ascii_case(&crc)) {
            return Some(format!("crc32:{crc}"));
        }
        None
    }
}

/// An N64 ROM in big-endian (.z64) byte order. The first four bytes tell
/// the order: 80 37 12 40 (z64), 37 80 40 12 (v64, swapped in pairs) or
/// 40 12 37 80 (n64, little-endian words).
pub fn to_big_endian(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    match data.get(..4) {
        Some([0x37, 0x80, 0x40, 0x12]) => out.chunks_exact_mut(2).for_each(|c| c.swap(0, 1)),
        Some([0x40, 0x12, 0x37, 0x80]) => out.chunks_exact_mut(4).for_each(|c| c.reverse()),
        _ => {}
    }
    out
}

#[derive(Debug)]
pub struct Match {
    /// The file name inside the archive (or of the file itself).
    pub name: String,
    pub checksum: String,
    pub data: Vec<u8>,
}

/// Look through `path` (a .zip, a .7z, or a plain file) for a file that
/// matches `wanted`. With an empty `wanted`, the first file with an allowed
/// extension matches. Files above `max_size` bytes are skipped.
pub fn find_match(path: &Path, wanted: &Wanted, max_size: u64) -> anyhow::Result<Option<Match>> {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let mut found = None;
    let mut check = |name: &str, data: Vec<u8>| -> bool {
        if !wanted.extension_ok(name) {
            return false;
        }
        let checksum = if wanted.is_empty() {
            Some("unchecked".to_string())
        } else {
            wanted.matches(&data)
        };
        if let Some(checksum) = checksum {
            found = Some(Match {
                name: name.rsplit(['/', '\\']).next().unwrap_or(name).to_string(),
                checksum,
                data,
            });
            return true;
        }
        false
    };

    if lower.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(File::open(path)?).context("not a valid .zip")?;
        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            if !file.is_file() || file.size() > max_size {
                continue;
            }
            let name = file.name().to_string();
            let mut data = Vec::with_capacity(file.size() as usize);
            file.read_to_end(&mut data)?;
            if check(&name, data) {
                break;
            }
        }
    } else if lower.ends_with(".7z") {
        let mut reader = sevenz_rust::SevenZReader::open(path, sevenz_rust::Password::empty())
            .context("not a valid .7z")?;
        reader
            .for_each_entries(|entry, reader| {
                if entry.is_directory() || entry.size() > max_size {
                    // The entry must still be read to reach the next one.
                    std::io::copy(reader, &mut std::io::sink())?;
                    return Ok(true);
                }
                let mut data = Vec::with_capacity(entry.size() as usize);
                reader.read_to_end(&mut data)?;
                Ok(!check(entry.name(), data))
            })
            .context("could not read the .7z")?;
    } else {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if std::fs::metadata(path)?.len() <= max_size {
            check(&name, std::fs::read(path)?);
        }
    }
    Ok(found)
}

/// Write `data` to `dir/name` without replacing a different file; returns
/// the path. An equal file that is already there is kept.
pub fn save(dir: &Path, name: &str, data: &[u8]) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(crate::settings::sanitize_file_name(name));
    if let Ok(existing) = std::fs::read(&path) {
        if existing == data {
            return Ok(path);
        }
        anyhow::bail!("{} exists and is a different file", path.display());
    }
    let tmp = path.with_extension("romfetcher.part");
    let mut f = File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn n64_byte_orders_agree() {
        let z64 = [0x80, 0x37, 0x12, 0x40, 1, 2, 3, 4];
        let v64 = [0x37, 0x80, 0x40, 0x12, 2, 1, 4, 3];
        let n64 = [0x40, 0x12, 0x37, 0x80, 4, 3, 2, 1];
        assert_eq!(to_big_endian(&v64), z64);
        assert_eq!(to_big_endian(&n64), z64);
        assert_eq!(to_big_endian(&z64), z64);
    }

    #[test]
    fn finds_a_matching_file_in_a_zip() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("game.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&zip_path).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("readme.txt", opts).unwrap();
            w.write_all(b"hello").unwrap();
            w.start_file("Game (USA).z64", opts).unwrap();
            w.write_all(b"rom bytes").unwrap();
            w.finish().unwrap();
        }
        let wanted = Wanted {
            sha1: vec![format!("{:x}", Sha1::digest(b"rom bytes"))],
            extensions: vec!["z64".into()],
            ..Wanted::default()
        };
        let m = find_match(&zip_path, &wanted, 1 << 30).unwrap().unwrap();
        assert_eq!(m.name, "Game (USA).z64");
        assert!(m.checksum.starts_with("sha1:"));

        let other = Wanted {
            sha1: vec!["00".into()],
            ..Wanted::default()
        };
        assert!(find_match(&zip_path, &other, 1 << 30).unwrap().is_none());
    }
}
