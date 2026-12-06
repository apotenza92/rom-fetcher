//! Planet Emulation (planetemu.net). It hosts ROMs that it has permission
//! to share (homebrew, public domain and freely distributable titles).
//! Downloads are a POST of the ROM id from the game page.

use scraper::{Html, Selector};

use super::Source;
use crate::http;
use crate::model::{Fetch, Hashes, RomEntry, SourceId};
use crate::naming::parse_name;
use crate::platform::Platform;

pub const BASE: &str = "https://www.planetemu.net";

pub struct PlanetEmu {
    client: reqwest::blocking::Client,
}

impl PlanetEmu {
    pub fn new() -> Self {
        Self {
            client: http::client(),
        }
    }
}

impl Default for PlanetEmu {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for PlanetEmu {
    fn id(&self) -> SourceId {
        SourceId::PlanetEmu
    }

    fn search(&self, query: &str) -> anyhow::Result<Vec<RomEntry>> {
        let url = format!("{BASE}/recherche?q={}", http::encode(query));
        let html = self.client.get(url).send()?.error_for_status()?.text()?;
        Ok(parse_search(&html))
    }
}

pub fn parse_search(html: &str) -> Vec<RomEntry> {
    let doc = Html::parse_document(html);
    let link = Selector::parse(r#"a[href^="/rom/"]"#).unwrap();
    let mut out: Vec<RomEntry> = Vec::new();
    for a in doc.select(&link) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let name = a.text().collect::<String>().trim().to_string();
        if name.is_empty() || out.iter().any(|e| e.page_url.ends_with(href)) {
            continue;
        }
        // /rom/<set-slug>/<rom-slug>
        let set = href.split('/').nth(2).unwrap_or_default();
        let page_url = format!("{BASE}{href}");
        out.push(RomEntry {
            source: SourceId::PlanetEmu,
            platform: Platform::from_label(set),
            parsed: parse_name(&name),
            file_name: None,
            name,
            size: None,
            hashes: Hashes::default(),
            fetch: Fetch::PlanetEmuForm {
                page_url: page_url.clone(),
                rom_id: String::new(),
            },
            page_url,
            collection: Some(set.replace('-', " ")),
        });
    }
    out
}

/// Read the ROM id and file name from a game page's download form.
pub fn parse_download_form(html: &str) -> Option<(String, Option<String>)> {
    let doc = Html::parse_document(html);
    let form = Selector::parse("form.downloadForm").unwrap();
    let id = Selector::parse(r#"input[name="id"]"#).unwrap();
    let form = doc.select(&form).next()?;
    let rom_id = form.select(&id).next()?.value().attr("value")?.to_string();
    let file_name = form.value().attr("data-filename").map(str::to_string);
    Some((rom_id, file_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_search_and_form() {
        let html = r#"<a href="/rom/amstrad-cpc-games-dsk/zelda-1991-le-chat-cyril-fr">Zelda (1991)(Le Chat Cyril)(fr)</a>
<a href="/rom/amstrad-cpc-games-dsk/zelda-1991-le-chat-cyril-fr">Zelda (1991)(Le Chat Cyril)(fr)</a>"#;
        let rows = parse_search(html);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].platform.0, "cpc");
        assert_eq!(rows[0].parsed.title, "Zelda");

        let form = r#"<form class="downloadForm" action="/download/rom" method="post" data-size="29728" data-filename="Zelda (1991)(Le Chat Cyril)(fr).zip">
<input type="hidden" name="id" value="85281"></form>"#;
        assert_eq!(
            parse_download_form(form),
            Some((
                "85281".into(),
                Some("Zelda (1991)(Le Chat Cyril)(fr).zip".into())
            ))
        );
    }
}
