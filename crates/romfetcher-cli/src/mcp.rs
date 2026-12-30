//! A Model Context Protocol server on stdin and stdout (JSON-RPC 2.0, one
//! message per line). AI agents use it to search for and download games.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::AtomicBool;

use romfetcher_core::api::{self, find_version, game_view};
use romfetcher_core::download::{VersionOutcome, download_version_retrying};
use romfetcher_core::settings::TorrentAction;
use romfetcher_core::sources::prowlarr::TorrentHit;
use romfetcher_core::torrent;
use romfetcher_core::{AppPaths, Engine, GameGroup, Settings};
use serde_json::{Value, json};

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

struct Server {
    paths: AppPaths,
    settings: Settings,
    engine: Engine,
    /// Results of earlier searches by search number, so that `download_rom`
    /// can use an id such as `s2:3.1`.
    searches: HashMap<u32, (Vec<GameGroup>, Vec<TorrentHit>)>,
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
            "description": "Search ROM sites (archive.org No-Intro and Redump sets, Vimm's Lair, Planet Emulation) for a game. Results are deduplicated: one entry per game and platform, with the best version for the user's region first. Each result and version has an id for download_rom. When the user set up Prowlarr, 'torrents' lists torrent results too (ids such as 's1:t2'); 'pack' torrents are full sets, from which download_rom can get one file. Prefer 'results' over torrents.",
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
            "description": "Download a version found by search_roms into the user's download folder (set in ROMFetcher settings). Give the id from search_roms, for example 's1:2' (best version of result 2) or 's1:2.3'. Multi-disc games download all discs. Some versions are browser-only (a human check or login); the reply then gives the page URL for the user. For a torrent id ('s1:t2'), the user's torrent action applies (built-in client, their torrent app, or Prowlarr's download client); for a pack, give 'file' (a file name from list_torrent_files).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "A result, version or torrent id from search_roms." },
                    "directory": { "type": "string", "description": "Optional folder that replaces the configured download folder." },
                    "file": { "type": "string", "description": "Torrents only: the file name (or words in it) to get from the torrent." },
                    "action": { "type": "string", "enum": ["file", "builtin", "open", "prowlarr"], "description": "Torrents only: replace the user's torrent action. Use it only when the user asks." }
                },
                "required": ["id"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true }
        },
        {
            "name": "list_torrent_files",
            "description": "List the files in a torrent from search_roms (id such as 's1:t2'). Use it to find one game in a pack. Reading a magnet link's file list can take a minute.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "filter": { "type": "string", "description": "Optional words that file names must contain." }
                },
                "required": ["id"]
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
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
            "description": "Change one ROMFetcher setting. Keys: download_dir, regions (comma list such as 'usa,europe,japan'), group_versions, sort_by_platform, verify_downloads, platform_dir.<platform id>, hide.<betas_and_protos|demos|hacks_and_translations|bad_dumps|unlicensed>, source.<internet-archive|vimm|planet-emu|prowlarr>, prowlarr.url, prowlarr.api_key, prowlarr.indexers, prowlarr.min_seeders, torrent.action (file|builtin|open|prowlarr), torrent.bind_interface. Change settings only when the user asks.",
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
            "list_torrent_files" => self.torrent_files(&args),
            "list_platforms" => Ok(serde_json::to_value(api::platforms()).unwrap()),
            "get_settings" => Ok(json!({
                "settings": self.settings.redacted(),
                "settings_file": self.paths.settings_file,
            })),
            "update_setting" => self.update_setting(&args),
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
        let torrents = api::filter_torrents(outcome.torrents, platform);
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
        let torrent_views: Vec<Value> = torrents
            .iter()
            .take(limit)
            .enumerate()
            .map(|(i, t)| {
                let mut v = serde_json::to_value(api::torrent_view(i, t)).unwrap();
                prefix_ids(&mut v, n);
                v
            })
            .collect();
        let total = groups.len();
        self.searches.insert(n, (groups, torrents));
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
            "torrents": torrent_views,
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
        let (groups, torrents) = self.searches.get(&search).ok_or_else(|| {
            anyhow::anyhow!("search {search} is not known; run search_roms again")
        })?;
        if local.starts_with('t') {
            let hit = api::find_torrent(torrents, local)
                .ok_or_else(|| anyhow::anyhow!("no torrent {id}"))?
                .clone();
            return self.torrent_download(&hit, args);
        }
        let version = find_version(groups, local)
            .ok_or_else(|| anyhow::anyhow!("no result {id}"))?
            .clone();
        let dir = args
            .get("directory")
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from);
        // Stdout carries the MCP messages, so waits go to stderr.
        match download_version_retrying(
            &version,
            &self.settings,
            dir.as_deref(),
            &mut |_, _, _| {},
            &mut |wait, reason| eprintln!("{reason}. Next try in {} s.", wait.as_secs()),
        )? {
            VersionOutcome::Saved(files) => Ok(json!({
                "title": version.best().parsed.display_title,
                "version": version.label(),
                "files": files,
            })),
            VersionOutcome::Cancelled => Err(anyhow::anyhow!("the download was cancelled")),
        }
    }

    fn find_torrent(&self, id: &str) -> anyhow::Result<TorrentHit> {
        let (search, local) = match id.split_once(':') {
            Some((s, rest)) => (
                s.trim_start_matches('s')
                    .parse::<u32>()
                    .map_err(|_| anyhow::anyhow!("bad id {id:?}"))?,
                rest,
            ),
            None => (self.next_search.saturating_sub(1), id),
        };
        let (_, torrents) = self.searches.get(&search).ok_or_else(|| {
            anyhow::anyhow!("search {search} is not known; run search_roms again")
        })?;
        api::find_torrent(torrents, local)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no torrent {id}"))
    }

    fn torrent_files(&mut self, args: &Value) -> anyhow::Result<Value> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("id is required"))?;
        let hit = self.find_torrent(id)?;
        let prowlarr = self.engine.prowlarr(&self.settings);
        let contents = torrent::list_files(
            prowlarr.as_ref(),
            &hit.link,
            &self.settings.torrent,
            &self.paths.cache_dir.join("torrent-staging"),
        )?;
        let filter = args.get("filter").and_then(Value::as_str).unwrap_or("");
        let files: Vec<_> = if filter.trim().is_empty() {
            contents.files.iter().collect()
        } else {
            torrent::find_files(&contents, filter)
        };
        let shown: Vec<_> = files.iter().take(200).collect();
        Ok(json!({
            "name": contents.name,
            "total_files": contents.files.len(),
            "total_size_bytes": contents.total_size,
            "matching_files": files.len(),
            "files": shown,
        }))
    }

    fn torrent_download(&mut self, hit: &TorrentHit, args: &Value) -> anyhow::Result<Value> {
        let prowlarr = self.engine.prowlarr(&self.settings);
        let action = match args.get("action").and_then(Value::as_str) {
            Some("file") => TorrentAction::File,
            Some("builtin") => TorrentAction::Builtin,
            Some("open") => TorrentAction::Open,
            Some("prowlarr") => TorrentAction::Prowlarr,
            Some(other) => anyhow::bail!("unknown action {other:?}"),
            // Only the built-in client can get one file from a torrent.
            None if args.get("file").is_some() => TorrentAction::Builtin,
            None => self.settings.torrent.action,
        };
        let staging = self.paths.cache_dir.join("torrent-staging");
        let mut only = None;
        if let Some(pattern) = args.get("file").and_then(Value::as_str) {
            if action != TorrentAction::Builtin {
                anyhow::bail!("'file' works only with the built-in client");
            }
            let contents = torrent::list_files(
                prowlarr.as_ref(),
                &hit.link,
                &self.settings.torrent,
                &staging,
            )?;
            let found = torrent::find_files(&contents, pattern);
            if found.is_empty() {
                anyhow::bail!("no file in the torrent matches {pattern:?}; use list_torrent_files");
            }
            if found.len() > 20 {
                anyhow::bail!(
                    "{} files match {pattern:?}; give a more exact name",
                    found.len()
                );
            }
            only = Some(found.iter().map(|f| f.index).collect());
        } else if hit.pack && action == TorrentAction::Builtin {
            anyhow::bail!(
                "this torrent is a pack; give 'file' (find names with list_torrent_files)"
            );
        }
        let dir = args
            .get("directory")
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| self.settings.target_dir(hit.platform));
        let cancel = AtomicBool::new(false);
        let outcome = torrent::act(
            action,
            prowlarr.as_ref(),
            &hit.link,
            &hit.title,
            only,
            &dir,
            &self.paths.cache_dir,
            &self.settings.torrent,
            &cancel,
            &mut |_, _| {},
        )?;
        Ok(json!({ "torrent": hit.raw_title, "outcome": outcome }))
    }

    fn update_setting(&mut self, args: &Value) -> anyhow::Result<Value> {
        let key = args.get("key").and_then(Value::as_str).unwrap_or("");
        let value = args.get("value").and_then(Value::as_str).unwrap_or("");
        // Read the file again so that changes from the app are kept.
        let mut settings = Settings::load(&self.paths.settings_file)?;
        api::set_setting(&mut settings, key, value)?;
        settings.save(&self.paths.settings_file)?;
        self.settings = settings;
        Ok(json!({ "updated": key, "settings": self.settings.redacted() }))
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

#[test]
fn update_setting_hides_the_saved_key_in_both_response_formats() -> anyhow::Result<()> {
    let root = std::env::temp_dir().join(format!("romfetcher-mcp-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let paths = AppPaths {
        settings_file: root.join("settings.json"),
        cache_dir: root.join("cache"),
        data_dir: root.join("data"),
    };
    let mut settings = Settings::default();
    settings.prowlarr.api_key = "synthetic-mcp-test-key".into();
    settings.save(&paths.settings_file)?;
    let mut server = Server {
        engine: Engine::new(&paths, &settings),
        settings,
        paths,
        searches: HashMap::new(),
        next_search: 1,
    };
    let response = server.call_tool(&json!({
        "name": "update_setting",
        "arguments": { "key": "download_dir", "value": "test-downloads" }
    }));
    let saved = Settings::load(&server.paths.settings_file)?;
    drop(server);
    std::fs::remove_dir_all(root)?;

    assert_eq!(saved.prowlarr.api_key, "synthetic-mcp-test-key");
    assert_eq!(saved.download_dir, std::path::Path::new("test-downloads"));
    assert_eq!(response["isError"], false);
    assert_eq!(
        response["structuredContent"]["settings"],
        json!(saved.redacted())
    );
    assert!(!response.to_string().contains(&saved.prowlarr.api_key));
    Ok(())
}
