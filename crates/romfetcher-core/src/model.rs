//! Search results and the data that every source returns.

use serde::{Deserialize, Serialize};

use crate::naming::ParsedName;
use crate::platform::Platform;

/// File checksums that a source publishes. Equal checksums mean equal files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hashes {
    pub crc32: Option<String>,
    pub md5: Option<String>,
    pub sha1: Option<String>,
}

impl Hashes {
    pub fn is_empty(&self) -> bool {
        self.crc32.is_none() && self.md5.is_none() && self.sha1.is_none()
    }

    /// True when both sides have at least one checksum in common and every
    /// common checksum is equal.
    pub fn same_file(&self, other: &Hashes) -> bool {
        let pairs = [
            (&self.sha1, &other.sha1),
            (&self.md5, &other.md5),
            (&self.crc32, &other.crc32),
        ];
        let mut compared = false;
        for (a, b) in pairs {
            if let (Some(a), Some(b)) = (a, b) {
                if !a.eq_ignore_ascii_case(b) {
                    return false;
                }
                compared = true;
            }
        }
        compared
    }
}

/// How ROMFetcher gets the file for a result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fetch {
    /// A plain HTTP GET of this URL gives the file.
    Direct { url: String },
    /// Planet Emulation: load the page for a session cookie, then POST the
    /// ROM id to the download form.
    PlanetEmuForm { page_url: String, rom_id: String },
    /// Vimm's Lair: the game page has a human check. FlareSolverr passes it
    /// once for a session; then the page gives a download token for each
    /// disc of the game.
    VimmForm { page_url: String },
    /// The site needs a person (a human check or a login). ROMFetcher opens
    /// the page in the browser.
    Browser { reason: String },
}

/// One file on one site.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RomEntry {
    pub source: SourceId,
    pub platform: Platform,
    /// The name as the site shows it, usually a No-Intro or Redump name.
    pub name: String,
    pub file_name: Option<String>,
    pub parsed: ParsedName,
    pub size: Option<u64>,
    pub hashes: Hashes,
    /// The human-readable page for this file.
    pub page_url: String,
    pub fetch: Fetch,
    /// The set or collection that holds the file, for display.
    pub collection: Option<String>,
}

/// The sites that ROMFetcher can search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceId {
    InternetArchive,
    Vimm,
    PlanetEmu,
    /// Torrent indexers through a Prowlarr server.
    Prowlarr,
}

impl SourceId {
    pub const ALL: [SourceId; 4] = [
        SourceId::InternetArchive,
        SourceId::Vimm,
        SourceId::PlanetEmu,
        SourceId::Prowlarr,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SourceId::InternetArchive => "Internet Archive",
            SourceId::Vimm => "Vimm's Lair",
            SourceId::PlanetEmu => "Planet Emulation",
            SourceId::Prowlarr => "Prowlarr",
        }
    }

    /// The Emulation General Wiki rating (dots out of 5), checked 2026-12-06.
    /// The Internet Archive sets are listed there separately, without dots.
    pub fn wiki_rating(self) -> Option<u8> {
        match self {
            SourceId::InternetArchive => None,
            SourceId::Vimm => Some(4),
            SourceId::PlanetEmu => Some(4),
            SourceId::Prowlarr => None,
        }
    }

    pub fn home_url(self) -> &'static str {
        match self {
            SourceId::InternetArchive => "https://archive.org/",
            SourceId::Vimm => "https://vimm.net/vault/",
            SourceId::PlanetEmu => "https://www.planetemu.net/",
            SourceId::Prowlarr => "https://prowlarr.com/",
        }
    }

    /// Lower is better when two sources have the same file.
    pub fn priority(self) -> u8 {
        match self {
            SourceId::InternetArchive => 0,
            SourceId::PlanetEmu => 1,
            SourceId::Vimm => 2,
            SourceId::Prowlarr => 3,
        }
    }
}
