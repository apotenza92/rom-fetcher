//! Platforms (consoles and computers) and the names that sites use for them.

use serde::{Deserialize, Serialize};

/// A platform, keyed by a short stable id such as `snes` or `ps2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Platform(pub &'static str);

impl<'de> Deserialize<'de> for Platform {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let id = String::deserialize(d)?;
        Ok(platform_from_str(&id))
    }
}

pub struct PlatformInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// Lower-case names, abbreviations and site labels that mean this platform.
    pub aliases: &'static [&'static str],
}

pub const PLATFORMS: &[PlatformInfo] = &[
    p(
        "nes",
        "Nintendo Entertainment System",
        &[
            "nes",
            "famicom",
            "nintendo entertainment system",
            "nintendo-nes",
            "nintendo-entertainment-system",
        ],
    ),
    p(
        "snes",
        "Super Nintendo",
        &[
            "snes",
            "super nintendo",
            "super famicom",
            "sfc",
            "super nintendo entertainment system",
            "nintendo-super-nintendo",
            "super-nintendo",
        ],
    ),
    p("n64", "Nintendo 64", &["n64", "nintendo 64", "nintendo-64"]),
    p("gb", "Game Boy", &["gb", "game boy", "gameboy", "game-boy"]),
    p(
        "gbc",
        "Game Boy Color",
        &["gbc", "game boy color", "gameboy color", "game-boy-color"],
    ),
    p(
        "gba",
        "Game Boy Advance",
        &[
            "gba",
            "game boy advance",
            "gameboy advance",
            "game-boy-advance",
        ],
    ),
    p("vb", "Virtual Boy", &["vb", "virtual boy", "virtual-boy"]),
    p(
        "nds",
        "Nintendo DS",
        &["ds", "nds", "nintendo ds", "nintendo-ds"],
    ),
    p(
        "3ds",
        "Nintendo 3DS",
        &["3ds", "nintendo 3ds", "nintendo-3ds"],
    ),
    p(
        "gc",
        "GameCube",
        &["gamecube", "gc", "ngc", "nintendo gamecube", "game cube"],
    ),
    p("wii", "Wii", &["wii", "nintendo wii", "wiiware"]),
    p("wiiu", "Wii U", &["wii u", "wiiu"]),
    p("switch", "Nintendo Switch", &["switch", "nintendo switch"]),
    p(
        "sms",
        "Master System",
        &[
            "sms",
            "master system",
            "sega master system",
            "mark iii",
            "master-system",
        ],
    ),
    p(
        "md",
        "Mega Drive / Genesis",
        &[
            "genesis",
            "mega drive",
            "megadrive",
            "md",
            "sega genesis",
            "mega-drive",
            "sega-genesis",
        ],
    ),
    p(
        "gg",
        "Game Gear",
        &["gg", "game gear", "gamegear", "game-gear"],
    ),
    p("32x", "Sega 32X", &["32x", "sega 32x"]),
    p(
        "scd",
        "Sega CD / Mega-CD",
        &["segacd", "sega cd", "mega-cd", "mega cd", "scd", "sega-cd"],
    ),
    p(
        "saturn",
        "Sega Saturn",
        &["saturn", "sega saturn", "sega-saturn"],
    ),
    p("dc", "Dreamcast", &["dreamcast", "dc", "sega dreamcast"]),
    p(
        "a2600",
        "Atari 2600",
        &[
            "atari 2600",
            "2600",
            "atari2600",
            "a2600",
            "atari-2600",
            "vcs",
        ],
    ),
    p(
        "a5200",
        "Atari 5200",
        &["atari 5200", "5200", "atari5200", "atari-5200"],
    ),
    p(
        "a7800",
        "Atari 7800",
        &["atari 7800", "7800", "atari7800", "atari-7800"],
    ),
    p(
        "jaguar",
        "Atari Jaguar",
        &["jaguar", "atari jaguar", "atari-jaguar"],
    ),
    p("lynx", "Atari Lynx", &["lynx", "atari lynx", "atari-lynx"]),
    p("atarist", "Atari ST", &["atari st", "atari-st"]),
    p(
        "pce",
        "PC Engine / TurboGrafx-16",
        &[
            "tg16",
            "turbografx-16",
            "turbografx 16",
            "pc engine",
            "pce",
            "pc-engine",
        ],
    ),
    p(
        "pcecd",
        "PC Engine CD / TurboGrafx-CD",
        &["tgcd", "turbografx-cd", "pc engine cd", "pce cd"],
    ),
    p(
        "ps1",
        "PlayStation",
        &["ps1", "psx", "playstation", "sony playstation", "psone"],
    ),
    p(
        "ps2",
        "PlayStation 2",
        &["ps2", "playstation 2", "playstation2"],
    ),
    p(
        "ps3",
        "PlayStation 3",
        &["ps3", "playstation 3", "playstation3"],
    ),
    p(
        "ps4",
        "PlayStation 4",
        &["ps4", "playstation 4", "playstation4"],
    ),
    p(
        "ps5",
        "PlayStation 5",
        &["ps5", "playstation 5", "playstation5"],
    ),
    p(
        "psp",
        "PlayStation Portable",
        &["psp", "playstation portable"],
    ),
    p("vita", "PlayStation Vita", &["vita", "ps vita", "psvita"]),
    p("xbox", "Xbox", &["xbox"]),
    p("x360", "Xbox 360", &["xbox360", "xbox 360", "x360"]),
    p(
        "arcade",
        "Arcade",
        &[
            "arcade", "mame", "fbneo", "cps1", "cps2", "cps3", "neogeo", "neo geo", "neo-geo",
        ],
    ),
    p("ngcd", "Neo Geo CD", &["neo geo cd", "neogeo cd", "ngcd"]),
    p(
        "ngp",
        "Neo Geo Pocket",
        &["ngp", "neo geo pocket", "neo-geo-pocket"],
    ),
    p("ws", "WonderSwan", &["wonderswan", "ws", "wsc"]),
    p(
        "amiga",
        "Amiga",
        &["amiga", "commodore amiga", "commodore-amiga"],
    ),
    p(
        "c64",
        "Commodore 64",
        &["c64", "commodore 64", "commodore-c64"],
    ),
    p("cpc", "Amstrad CPC", &["amstrad cpc", "cpc", "amstrad-cpc"]),
    p("msx", "MSX", &["msx", "msx2"]),
    p(
        "dos",
        "PC (DOS)",
        &["dos", "pc", "ms-dos", "pc dos", "msdos"],
    ),
    p("win", "PC (Windows)", &["windows", "pc windows"]),
    p("3do", "3DO", &["3do", "panasonic 3do"]),
    p("cdi", "Philips CD-i", &["cd-i", "cdi", "philips cd-i"]),
];

const fn p(id: &'static str, name: &'static str, aliases: &'static [&'static str]) -> PlatformInfo {
    PlatformInfo { id, name, aliases }
}

impl Platform {
    pub const UNKNOWN: Platform = Platform("other");

    pub fn info(self) -> Option<&'static PlatformInfo> {
        PLATFORMS.iter().find(|info| info.id == self.0)
    }

    pub fn name(self) -> &'static str {
        self.info().map(|i| i.name).unwrap_or("Other")
    }

    pub fn from_id(id: &str) -> Option<Platform> {
        PLATFORMS
            .iter()
            .find(|info| info.id == id)
            .map(|info| Platform(info.id))
    }

    /// Find the platform for a site label such as `GameCube`, `SNES` or
    /// `nintendo-super-nintendo-entertainment-system-sfc`.
    pub fn from_label(label: &str) -> Platform {
        let words = |text: &str| {
            text.to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let label = words(label);
        // Exact alias first.
        if let Some(info) = PLATFORMS
            .iter()
            .find(|i| i.aliases.iter().any(|a| words(a) == label))
        {
            return Platform(info.id);
        }
        // Then the longest alias that is a run of whole words in the label,
        // so that "super nintendo entertainment system" wins over
        // "nintendo entertainment system", and "game boy color" over "game boy".
        let padded = format!(" {label} ");
        let mut best: Option<(&PlatformInfo, usize)> = None;
        for info in PLATFORMS {
            for alias in info.aliases {
                let alias = words(alias);
                if alias.len() >= 3
                    && padded.contains(&format!(" {alias} "))
                    && best.is_none_or(|(_, len)| alias.len() > len)
                {
                    best = Some((info, alias.len()));
                }
            }
        }
        best.map(|(i, _)| Platform(i.id))
            .unwrap_or(Platform::UNKNOWN)
    }
}

/// Deserialize a platform id from settings or the catalog. Unknown ids map
/// to `other` so that old files keep loading.
pub fn platform_from_str(id: &str) -> Platform {
    Platform::from_id(id).unwrap_or(Platform::UNKNOWN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_site_labels() {
        assert_eq!(Platform::from_label("GameCube").0, "gc");
        assert_eq!(Platform::from_label("SNES").0, "snes");
        assert_eq!(Platform::from_label("GBC").0, "gbc");
        assert_eq!(
            Platform::from_label("nintendo-game-boy-color-games").0,
            "gbc"
        );
        assert_eq!(Platform::from_label("amstrad-cpc-games-dsk").0, "cpc");
        assert_eq!(
            Platform::from_label("nintendo-super-nintendo-entertainment-system").0,
            "snes"
        );
        assert_eq!(Platform::from_label("og xbox").0, "xbox");
        assert_eq!(Platform::from_label("n64").0, "n64");
        assert_eq!(Platform::from_label("Mystery Box").0, "other");
    }
}
