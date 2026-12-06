//! Vimm's Lair (vimm.net). Search pages are open; each game page has a
//! Cloudflare Turnstile check, so ROMFetcher opens game pages in the browser.

use scraper::{Html, Selector};

use super::Source;
use crate::http;
use crate::model::{Fetch, Hashes, RomEntry, SourceId};
use crate::naming::{Region, parse_name};
use crate::platform::Platform;

const BASE: &str = "https://vimm.net";

pub struct Vimm {
    client: reqwest::blocking::Client,
}

impl Vimm {
    pub fn new() -> Self {
        Self {
            client: http::client(),
        }
    }
}

impl Default for Vimm {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for Vimm {
    fn id(&self) -> SourceId {
        SourceId::Vimm
    }

    fn search(&self, query: &str) -> anyhow::Result<Vec<RomEntry>> {
        let url = format!("{BASE}/vault/?p=list&q={}", http::encode(query));
        let response = self.client.get(url).send()?;
        // Vimm answers a search without results with 404.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        Ok(parse_search(&response.error_for_status()?.text()?))
    }
}

pub fn parse_search(html: &str) -> Vec<RomEntry> {
    let doc = Html::parse_document(html);
    let row = Selector::parse("tr").unwrap();
    let cell = Selector::parse("td").unwrap();
    let link = Selector::parse(r#"a[href^="/vault/"]"#).unwrap();
    let flag = Selector::parse("img.flag").unwrap();

    let mut out = Vec::new();
    for tr in doc.select(&row) {
        let cells: Vec<_> = tr.select(&cell).collect();
        if cells.len() < 3 {
            continue;
        }
        let Some(a) = cells[1].select(&link).next() else {
            continue;
        };
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        if !href[7..].starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let system = cells[0].text().collect::<String>();
        let title = a.text().collect::<String>().trim().to_string();
        let regions: Vec<Region> = cells[2]
            .select(&flag)
            .filter_map(|img| img.value().attr("title"))
            .filter_map(Region::parse)
            .collect();
        let version = cells
            .get(3)
            .map(|c| c.text().collect::<String>().trim().to_string())
            .filter(|v| !v.is_empty() && v != "1.0" && v != "-");
        let unlicensed = cells[1].text().any(|t| t.trim() == "U");

        let mut parsed = parse_name(&title);
        if parsed.regions.is_empty() {
            parsed.regions = regions;
        }
        if let Some(v) = &version {
            parsed.revision = vimm_revision(v);
            parsed.version_label = Some(if parsed.revision > 0 && v.starts_with("1.") {
                format!("Rev {}", parsed.revision)
            } else {
                format!("v{v}")
            });
        }
        parsed.flags.unlicensed |= unlicensed;

        out.push(RomEntry {
            source: SourceId::Vimm,
            platform: Platform::from_label(&system),
            name: title,
            file_name: None,
            parsed,
            size: None,
            hashes: Hashes::default(),
            page_url: format!("{BASE}{href}"),
            fetch: Fetch::Browser {
                reason: "Vimm's Lair asks for a human check before each download.".into(),
            },
            collection: None,
        });
    }
    out
}

/// Vimm numbers versions from 1.0; No-Intro calls 1.1 "Rev 1".
fn vimm_revision(v: &str) -> u32 {
    let (major, minor) = v.split_once('.').unwrap_or((v, "0"));
    let major: u32 = major.parse().unwrap_or(1);
    let minor: u32 = minor.parse().unwrap_or(0);
    if major <= 1 {
        minor
    } else {
        major * 10 + minor
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<table><tr><th>System</th></tr>
<tr><td style="width:80px">GBA</td><td><img src="/images/icons/cart.svg" class="media-icon" title="Cartridge"><a href="/vault/5173" onmouseover="buildTooltip(this, 5173, 240, 160)">Classic NES Series: The Legend of Zelda</a></td><td><div><img src="/images/flags/usa.png" class="flag" title="USA"><img src="/images/flags/europe.png" class="flag" title="Europe"></div></td><td>1.0</td><td>-</td></tr>
<tr><td>GameCube</td><td><a href="/vault/39306">CD avec les codes Action Replay</a>&nbsp; <b class="redBorder" title="Unlicensed">U</b></td><td><img src="/images/flags/france.png" class="flag" title="France"></td><td>1.1</td><td>-</td></tr>
</table>"#;

    #[test]
    fn parses_result_rows() {
        let rows = parse_search(SAMPLE);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].platform.0, "gba");
        assert_eq!(rows[0].parsed.regions, vec![Region::Usa, Region::Europe]);
        assert_eq!(rows[0].page_url, "https://vimm.net/vault/5173");
        assert_eq!(rows[1].platform.0, "gc");
        assert!(rows[1].parsed.flags.unlicensed);
        assert_eq!(rows[1].parsed.version_label.as_deref(), Some("Rev 1"));
        assert_eq!(rows[1].parsed.revision, 1);
    }
}
