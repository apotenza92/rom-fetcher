//! A Model Context Protocol server on stdin and stdout (JSON-RPC 2.0, one
//! message per line). AI agents use it to search for and download games.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::AtomicBool;

use romfetcher_core::api::{self, find_version, game_view};
use romfetcher_core::download::{VersionOutcome, download_version};
use romfetcher_core::quiver;
use romfetcher_core::{AppPaths, Engine, GameGroup, Settings};
use serde_json::{Value, json};

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

struct Server {
    paths: AppPaths,
    settings: Settings,
    engine: Engine,
    /// Results of earlier searches by search number, so that `download_rom`
    /// can use an id such as `s2:3.1`.
    searches: HashMap<u32, Vec<GameGroup>>,
    next_search: u32,
}

pub fn serve(paths: AppPaths) -> anyhow::Result<()> {
    let settings = Settings::load(&paths.settings_file)?;
    let engine = Engine::new(&paths, &settings);
    let mut server = Server {
        paths,
        settings,
        engine,
        searches: HashMap::new(),
        next_search: 1,
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = batch.iter().filter_map(|m| server.handle(m)).collect();
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            Ok(message) => server.handle(&message),
            Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(reply) = reply {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tools() -> Value {
    json!([
        {
            "name": "search_roms",
            "description": "Search ROM sites (archive.org No-Intro and Redump sets, Vimm's Lair, Planet Emulation) for a game. Results are deduplicated: one entry per game and platform, with the best version for the user's region first. Each result and version has an id for download_rom.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Game title. Abbreviations and small typos work, for example 'ff7' or 'smw'." },
                    "platform": { "type": "string", "description": "Optional platform id or name, for example 'snes', 'ps1', 'Game Boy Advance'. Use list_platforms for ids." },
                    "limit": { "type": "integer", "description": "Maximum number of games to return (default 10).", "minimum": 1, "maximum": 50 }
                },
                "required": ["query"]
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
        },
        {
            "name": "download_rom",
            "description": "Download a version found by search_roms into the user's download folder (set in ROMFetcher settings). Give the id from search_roms, for example 's1:2' (best version of result 2) or 's1:2.3'. Multi-disc games download all discs. Some versions are browser-only (a human check or login); the reply then gives the page URL for the user.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "A result or version id from search_roms." },
                    "directory": { "type": "string", "description": "Optional folder that replaces the configured download folder." }
                },
                "required": ["id"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true }
        },
        {
            "name": "quiver_status",
            "description": "List the apps in the user's Quiver Launcher library that need a game file (a ROM or disc image), and whether each one is given, ready, missing or wrong.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "quiver_fetch",
            "description": "Get the missing game files for Quiver Launcher ports: find each on archive.org, check it against the checksums Quiver accepts, and save it in Quiver's copy folder, where Quiver finds it at Play. Give 'app' to do one app only (name or id). Ask the user before fetching for apps they did not mention.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Optional app name or id from quiver_status." },
                    "include_optional": { "type": "boolean", "description": "Also get optional files." }
                }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true }
        },
        {
            "name": "list_platforms",
            "description": "List the platform ids and names that ROMFetcher knows.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "get_settings",
            "description": "Show ROMFetcher settings: download folders, region priority, filters and enabled sources.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "update_setting",
            "description": "Change one ROMFetcher setting. Keys: download_dir, regions (comma list such as 'usa,europe,japan'), group_versions, sort_by_platform, verify_downloads, platform_dir.<platform id>, hide.<betas_and_protos|demos|hacks_and_translations|bad_dumps|unlicensed>, source.<internet-archive|vimm|planet-emu>. Change settings only when the user asks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["key", "value"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        }
    ])
}

impl Server {
    fn handle(&mut self, message: &Value) -> Option<Value> {
        let method = message.get("method")?.as_str()?;
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(json!({}));
        // Notifications (no id) get no reply.
        let id = id?;
        let result = match method {
            "initialize" => {
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSIONS[0]);
                let version = PROTOCOL_VERSIONS
                    .iter()
                    .find(|v| **v == asked)
                    .unwrap_or(&PROTOCOL_VERSIONS[0]);
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "romfetcher", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Use search_roms to find a game, show the user the best match, then call download_rom with its id. Download only what the user asked for."
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => Ok(self.call_tool(&params)),
            "resources/list" => Ok(json!({ "resources": [] })),
            "prompts/list" => Ok(json!({ "prompts": [] })),
            _ => Err((-32601, format!("unknown method {method}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, msg)) => error(id, code, &msg),
        })
    }

    fn call_tool(&mut self, params: &Value) -> Value {
        // Read the settings file for each call, so that changes made in the
        // desktop app apply at once.
        if let Ok(settings) = Settings::load(&self.paths.settings_file) {
            self.settings = settings;
        }
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        let result = match name {
            "search_roms" => self.search(&args),
            "download_rom" => self.download(&args),
            "list_platforms" => Ok(serde_json::to_value(api::platforms()).unwrap()),
            "get_settings" => Ok(json!({
                "settings": self.settings,
                "settings_file": self.paths.settings_file,
            })),
            "update_setting" => self.update_setting(&args),
            "quiver_status" => self.quiver_status(),
            "quiver_fetch" => self.quiver_fetch(&args),
            _ => Err(anyhow::anyhow!("unknown tool {name}")),
        };
        match result {
            Ok(value) => json!({
                "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap() }],
                "structuredContent": value,
                "isError": false
            }),
            Err(e) => json!({
                "content": [{ "type": "text", "text": format!("{e:#}") }],
                "isError": true
            }),
        }
    }

    fn search(&mut self, args: &Value) -> anyhow::Result<Value> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .filter(|q| !q.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("query is required"))?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(10)
            .clamp(1, 50) as usize;
        let platform = args.get("platform").and_then(Value::as_str);
        let outcome = self.engine.search(query, &self.settings);
        let groups = api::filter_platform(outcome.groups, platform);
        let n = self.next_search;
        self.next_search += 1;
        let results: Vec<Value> = groups
            .iter()
            .take(limit)
            .enumerate()
            .map(|(i, g)| {
                let mut v = serde_json::to_value(game_view(i, g, 4)).unwrap();
                prefix_ids(&mut v, n);
                v
            })
            .collect();
        let total = groups.len();
        self.searches.insert(n, groups);
        // Keep the last 20 searches.
        self.searches.retain(|k, _| *k + 20 > n);
        let errors: Vec<String> = outcome
            .reports
            .iter()
            .filter_map(|r| {
                r.error
                    .as_ref()
                    .map(|e| format!("{}: {e}", r.source.name()))
            })
            .collect();
        Ok(json!({
            "query": query,
            "total_games": total,
            "results": results,
            "source_errors": errors,
        }))
    }

    fn download(&mut self, args: &Value) -> anyhow::Result<Value> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("id is required"))?;
        let (search, local) = match id.split_once(':') {
            Some((s, rest)) => (
                s.trim_start_matches('s')
                    .parse::<u32>()
                    .map_err(|_| anyhow::anyhow!("bad id {id:?}"))?,
                rest,
            ),
            None => (self.next_search.saturating_sub(1), id),
        };
        let groups = self.searches.get(&search).ok_or_else(|| {
            anyhow::anyhow!("search {search} is not known; run search_roms again")
        })?;
        let version = find_version(groups, local)
            .ok_or_else(|| anyhow::anyhow!("no result {id}"))?
            .clone();
        let dir = args
            .get("directory")
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from);
        let cancel = AtomicBool::new(false);
        match download_version(
            &version,
            &self.settings,
            dir.as_deref(),
            &cancel,
            &mut |_, _, _| {},
        )? {
            VersionOutcome::Saved(files) => Ok(json!({
                "title": version.best().parsed.display_title,
                "version": version.label(),
                "files": files,
            })),
            VersionOutcome::Cancelled => Err(anyhow::anyhow!("the download was cancelled")),
        }
    }

    fn quiver_dir(&self) -> anyhow::Result<std::path::PathBuf> {
        quiver::data_dir(&self.settings).ok_or_else(|| {
            anyhow::anyhow!(
                "Quiver Launcher's data folder was not found; set quiver_data_dir with update_setting"
            )
        })
    }

    fn quiver_status(&self) -> anyhow::Result<Value> {
        let dir = self.quiver_dir()?;
        let needs = quiver::needs(&dir, &self.settings)?;
        Ok(json!({ "quiver_data": dir, "needs": needs }))
    }

    fn quiver_fetch(&mut self, args: &Value) -> anyhow::Result<Value> {
        let dir = self.quiver_dir()?;
        let app = args
            .get("app")
            .and_then(Value::as_str)
            .map(str::to_lowercase);
        let optional = args
            .get("include_optional")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let needs = quiver::needs(&dir, &self.settings)?;
        let staging = self.paths.cache_dir.join("quiver-staging");
        let cancel = AtomicBool::new(false);
        let mut results = Vec::new();
        for need in needs.iter().filter(|n| {
            n.wants_download()
                && (n.required || optional)
                && app.as_deref().is_none_or(|a| {
                    n.app_id.to_lowercase() == a || n.app_name.to_lowercase().contains(a)
                })
        }) {
            let result = quiver::fetch(
                need,
                &self.engine,
                &self.settings,
                &staging,
                &cancel,
                &mut |_| {},
            );
            results.push(match result {
                Ok(f) => json!({ "app": need.app_name, "file": need.setup.label, "ok": true, "path": f.path, "checksum": f.checksum }),
                Err(e) => json!({ "app": need.app_name, "file": need.setup.label, "ok": false, "error": format!("{e:#}") }),
            });
        }
        if results.is_empty() {
            return Ok(
                json!({ "message": "Nothing to get: no matching app needs a missing file." }),
            );
        }
        Ok(
            json!({ "results": results, "note": "Quiver finds saved files when the user presses Play." }),
        )
    }

    fn update_setting(&mut self, args: &Value) -> anyhow::Result<Value> {
        let key = args.get("key").and_then(Value::as_str).unwrap_or("");
        let value = args.get("value").and_then(Value::as_str).unwrap_or("");
        // Read the file again so that changes from the app are kept.
        let mut settings = Settings::load(&self.paths.settings_file)?;
        api::set_setting(&mut settings, key, value)?;
        settings.save(&self.paths.settings_file)?;
        self.settings = settings;
        Ok(json!({ "updated": key, "settings": self.settings }))
    }
}

/// Write the search number into every id: `3.1` becomes `s2:3.1`.
fn prefix_ids(value: &mut Value, search: u32) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if k == "id"
                    && let Value::String(s) = v
                {
                    *s = format!("s{search}:{s}");
                } else {
                    prefix_ids(v, search);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| prefix_ids(v, search)),
        _ => {}
    }
}
