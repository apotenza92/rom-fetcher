//! Vimm's Lair (vimm.net). Search pages are open. Each game page has a
//! Cloudflare Turnstile check. FlareSolverr passes the check once, and the
//! session cookie then opens game pages for plain HTTP requests. Without
//! FlareSolverr, ROMFetcher opens game pages in the browser.

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context as _, bail};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Source;
use crate::http;
use crate::managed;
use crate::model::{Fetch, Hashes, RomEntry, SourceId};
use crate::naming::{Region, parse_name};
use crate::platform::Platform;
use crate::settings::AppPaths;

const BASE: &str = "https://vimm.net";

pub struct Vimm {
    client: reqwest::blocking::Client,
    paths: AppPaths,
}

impl Vimm {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            client: http::client(),
            paths,
        }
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
        let html = response.error_for_status()?.text()?;
        let mut rows = parse_search(&html);
        if managed::flaresolverr_available(&self.paths) {
            for row in &mut rows {
                row.fetch = Fetch::VimmForm {
                    page_url: row.page_url.clone(),
                };
            }
        }
        Ok(rows)
    }
}

/// Search results. Their fetch is [`Fetch::Browser`]; the caller changes it
/// when FlareSolverr can pass the human check.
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
                reason: "Vimm's Lair asks for a human check. ROMFetcher passes it with \
                         FlareSolverr, which comes with torrent search."
                    .into(),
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

/// A session that passed the human check.
#[derive(Clone, Serialize, Deserialize)]
struct Session {
    /// The vimm.net cookies, as a `Cookie` header.
    cookie: String,
    /// The browser that passed the check. The session is valid only for it.
    agent: String,
}

/// The download form of a game page.
#[derive(Debug, PartialEq)]
pub struct DownloadForm {
    /// The download server, for example `https://dl3.vimm.net/`.
    pub action: String,
    /// The form fields other than `mediaId` (the token).
    pub fields: Vec<(String, String)>,
    /// One file for each disc: media id and approximate size in bytes.
    pub media: Vec<(u64, Option<u64>)>,
}

/// A game page with its download form, ready to send.
pub struct Download {
    pub form: DownloadForm,
    agent: String,
}

impl Download {
    /// The approximate size of all discs.
    pub fn total(&self) -> Option<u64> {
        self.form.media.iter().map(|(_, size)| *size).sum()
    }

    /// One request for each disc.
    pub fn requests(
        &self,
        client: &reqwest::blocking::Client,
    ) -> Vec<reqwest::blocking::RequestBuilder> {
        self.form
            .media
            .iter()
            .map(|(id, _)| {
                let mut query = vec![("mediaId".to_string(), id.to_string())];
                query.extend(self.form.fields.iter().cloned());
                client
                    .get(&self.form.action)
                    .query(&query)
                    .header(reqwest::header::USER_AGENT, &self.agent)
                    .header(reqwest::header::REFERER, format!("{BASE}/"))
            })
            .collect()
    }
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session_file() -> std::path::PathBuf {
    AppPaths::standard().cache_dir.join("vimm-session.json")
}

fn saved_session() -> Option<Session> {
    let mut cached = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if cached.is_none() {
        *cached = std::fs::read_to_string(session_file())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
    }
    cached.clone()
}

fn save_session(session: Option<&Session>) {
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = session.cloned();
    let file = session_file();
    match session {
        Some(s) => {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&file, serde_json::to_string(s).unwrap_or_default());
        }
        None => {
            let _ = std::fs::remove_file(&file);
        }
    }
}

/// Load a game page and read its download form. Uses the saved session,
/// and passes the human check with FlareSolverr when the session is not
/// valid.
pub fn prepare_download(page_url: &str) -> anyhow::Result<Download> {
    // Downloads that start at the same time pass the check only once.
    static CHECK: Mutex<()> = Mutex::new(());
    let _one = CHECK.lock().unwrap_or_else(|e| e.into_inner());
    let client = http::client();
    if let Some(session) = saved_session() {
        let html = client
            .get(page_url)
            .header(reqwest::header::COOKIE, &session.cookie)
            .header(reqwest::header::USER_AGENT, &session.agent)
            .send()?
            .text()?;
        if let Some(form) = parse_download_form(&html) {
            return Ok(Download {
                form,
                agent: session.agent,
            });
        }
        if !html.contains("turnstile") {
            bail!("the Vimm's Lair page has no download form");
        }
        save_session(None);
    }
    let (form, session) = pass_check(page_url)?;
    save_session(Some(&session));
    Ok(Download {
        form,
        agent: session.agent,
    })
}

/// Open the page in FlareSolverr's browser. The check passes without a
/// click, and the page then submits itself.
fn pass_check(page_url: &str) -> anyhow::Result<(DownloadForm, Session)> {
    managed::ensure_flaresolverr(&AppPaths::standard())
        .context("Vimm's Lair needs FlareSolverr for its human check")?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(150))
        .build()?;
    let mut last = String::from("the human check did not pass");
    for wait in [8, 16] {
        let answer: Value = client
            .post(format!(
                "http://127.0.0.1:{}/v1",
                managed::FLARESOLVERR_PORT
            ))
            .json(&json!({
                "cmd": "request.get",
                "url": page_url,
                "maxTimeout": 90_000,
                "waitInSeconds": wait,
            }))
            .send()?
            .json()?;
        if answer["status"] != "ok" {
            last = answer["message"]
                .as_str()
                .unwrap_or("no answer")
                .to_string();
            continue;
        }
        let solution = &answer["solution"];
        let html = solution["response"].as_str().unwrap_or_default();
        let Some(form) = parse_download_form(html) else {
            continue;
        };
        let cookie = solution["cookies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| {
                c["domain"]
                    .as_str()
                    .is_some_and(|d| d.ends_with("vimm.net"))
            })
            .filter_map(|c| Some(format!("{}={}", c["name"].as_str()?, c["value"].as_str()?)))
            .collect::<Vec<_>>()
            .join("; ");
        let agent = solution["userAgent"]
            .as_str()
            .unwrap_or(http::BROWSER_USER_AGENT)
            .to_string();
        return Ok((form, Session { cookie, agent }));
    }
    bail!("FlareSolverr could not pass the human check of Vimm's Lair: {last}")
}

/// Read the download form of a game page: the server, the token, and the
/// media id of each disc of the selected version.
pub fn parse_download_form(html: &str) -> Option<DownloadForm> {
    let doc = Html::parse_document(html);
    let form = doc
        .select(&Selector::parse("form#dl-form").unwrap())
        .next()?;
    let action = form.value().attr("action")?;
    let action = if action.starts_with("//") {
        format!("https:{action}")
    } else {
        action.to_string()
    };
    let mut fields = Vec::new();
    let mut media_id = None;
    for input in form.select(&Selector::parse("input[name]").unwrap()) {
        let el = input.value();
        if el.attr("disabled").is_some() || el.attr("type") == Some("submit") {
            continue;
        }
        let (name, value) = (el.attr("name")?, el.attr("value").unwrap_or_default());
        if name == "mediaId" {
            media_id = value.parse::<u64>().ok();
        } else {
            fields.push((name.to_string(), value.to_string()));
        }
    }
    let media_id = media_id?;

    // `allMedia` lists every disc of every version. Take the discs of the
    // version of the default media id.
    let all: Vec<Value> = html
        .find("allMedia=")
        .and_then(|i| {
            serde_json::Deserializer::from_str(&html[i + "allMedia=".len()..])
                .into_iter::<Vec<Value>>()
                .next()?
                .ok()
        })
        .unwrap_or_default();
    let version = all
        .iter()
        .find(|m| m["ID"].as_u64() == Some(media_id))
        .map(|m| m["Version"].clone());
    let mut discs: Vec<&Value> = all
        .iter()
        .filter(|m| version.as_ref().is_some_and(|v| m["Version"] == *v))
        .collect();
    discs.sort_by_key(|m| m["SortOrder"].as_u64().unwrap_or(0));
    let size = |m: &Value| {
        m["Zipped"]
            .as_str()
            .and_then(|z| z.parse::<u64>().ok())
            .or_else(|| m["Zipped"].as_u64())
            .filter(|kb| *kb > 0)
            .map(|kb| kb * 1024)
    };
    let mut media: Vec<(u64, Option<u64>)> = discs
        .iter()
        .filter_map(|m| Some((m["ID"].as_u64()?, size(m))))
        .collect();
    if media.is_empty() {
        media.push((media_id, None));
    }
    Some(DownloadForm {
        action,
        fields,
        media,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<table><tr><th>System</th></tr>
<tr><td style="width:80px">GBA</td><td><img src="/images/icons/cart.svg" class="media-icon" title="Cartridge"><a href="/vault/5173" onmouseover="buildTooltip(this, 5173, 240, 160)">Classic NES Series: The Legend of Zelda</a></td><td><div><img src="/images/flags/usa.png" class="flag" title="USA"><img src="/images/flags/europe.png" class="flag" title="Europe"></div></td><td>1.0</td><td>-</td></tr>
<tr><td>GameCube</td><td><a href="/vault/39306">CD avec les codes Action Replay</a>&nbsp; <b class="redBorder" title="Unlicensed">U</b></td><td><img src="/images/flags/france.png" class="flag" title="France"></td><td>1.1</td><td>-</td></tr>
</table>"#;

    #[test]
    fn reads_the_download_form_with_all_discs() {
        let html = r#"<script>let allMedia=[{"ID":43962,"SortOrder":1,"Version":"1.0","Zipped":"471658"},{"ID":43963,"SortOrder":2,"Version":"1.0","Zipped":"464895"},{"ID":50000,"SortOrder":1,"Version":"1.1","Zipped":"1"}];</script>
<form action="//dl3.vimm.net/" method="POST" id="dl-form"><input type="hidden" name="mediaId" value="43962"><input type="hidden" name="alt" value="0" disabled><input type="hidden" name="token" value="abc="><input type="submit" value="Continue"></form>"#;
        let form = parse_download_form(html).unwrap();
        assert_eq!(form.action, "https://dl3.vimm.net/");
        assert_eq!(form.fields, vec![("token".to_string(), "abc=".to_string())]);
        assert_eq!(
            form.media,
            vec![(43962, Some(471658 * 1024)), (43963, Some(464895 * 1024))]
        );
        // The page with the human check has no form.
        assert!(parse_download_form(r#"<form id="turnstile-form"></form>"#).is_none());
    }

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
