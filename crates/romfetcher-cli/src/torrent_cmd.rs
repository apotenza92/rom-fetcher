//! Torrent and Prowlarr commands.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context as _, bail};
use romfetcher_core::managed::{self, SetupEvent, SiteState};
use romfetcher_core::settings::TorrentAction;
use romfetcher_core::sources::prowlarr::TorrentHit;
use romfetcher_core::torrent::{self, TorrentContents, TorrentOutcome};
use romfetcher_core::{AppPaths, Engine, Settings};

pub struct TorrentArgs<'a> {
    pub file: Option<&'a str>,
    pub action: Option<TorrentAction>,
    pub dir: Option<&'a Path>,
    pub json: bool,
}

/// A torrent from a magnet link or URL that the user gives.
pub fn user_hit(text: &str) -> TorrentHit {
    let link = romfetcher_core::sources::prowlarr::TorrentLink::from_user(text);
    let name = text
        .split("dn=")
        .nth(1)
        .and_then(|n| n.split('&').next())
        .map(percent_encoding_decode)
        .unwrap_or_else(|| "torrent".to_string());
    TorrentHit {
        title: name.clone(),
        raw_title: name,
        platform: romfetcher_core::Platform::UNKNOWN,
        regions: Vec::new(),
        size: None,
        seeders: None,
        leechers: None,
        indexers: Vec::new(),
        pack: false,
        score: 1.0,
        published: None,
        info_url: None,
        link,
    }
}

fn percent_encoding_decode(text: &str) -> String {
    let bytes = text.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&String::from_utf8_lossy(&bytes[i + 1..i + 3]), 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Print a torrent list for `search`.
pub fn print_torrents(torrents: &[TorrentHit], limit: usize) {
    if torrents.is_empty() {
        return;
    }
    println!("\nTorrents (Prowlarr):");
    for (i, t) in torrents.iter().enumerate().take(limit) {
        println!(
            "{:>4}. {}  [{}]{}\n      {} · {} seeders · {}",
            format!("t{}", i + 1),
            t.title,
            t.platform.name(),
            if t.pack { "  PACK" } else { "" },
            t.size
                .map(|s| format!("{:.1} MB", s as f64 / 1e6))
                .unwrap_or("? MB".into()),
            t.seeders.map(|s| s.to_string()).unwrap_or("?".into()),
            t.indexers.join(", ")
        );
        if t.raw_title != t.title {
            println!("      {}", t.raw_title);
        }
    }
    println!("Download one with: download <query> --pick t1 [--file NAME] [--open | --send]");
}

/// List the files in a torrent.
pub fn files(
    engine: &Engine,
    paths: &AppPaths,
    settings: &Settings,
    hit: &TorrentHit,
    json: bool,
) -> anyhow::Result<()> {
    let prowlarr = engine.prowlarr(settings);
    if !json {
        eprintln!(
            "reading the file list of {} (this can take a minute)",
            hit.raw_title
        );
    }
    let contents = torrent::list_files(
        prowlarr.as_ref(),
        &hit.link,
        &settings.torrent,
        &paths.cache_dir.join("torrent-staging"),
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&contents)?);
    } else {
        println!(
            "{} ({} files, {:.1} MB)",
            contents.name,
            contents.files.len(),
            contents.total_size as f64 / 1e6
        );
        for f in &contents.files {
            println!("  {:>10.1} MB  {}", f.size as f64 / 1e6, f.path);
        }
    }
    Ok(())
}

/// Save, download, open or send one torrent.
pub fn get(
    engine: &Engine,
    paths: &AppPaths,
    settings: &Settings,
    hit: &TorrentHit,
    args: &TorrentArgs,
) -> anyhow::Result<()> {
    let prowlarr = engine.prowlarr(settings);
    let prowlarr = prowlarr.as_ref();
    // Only the built-in client can get one file from a torrent.
    let action = args.action.unwrap_or(if args.file.is_some() {
        TorrentAction::Builtin
    } else {
        settings.torrent.action
    });
    let staging = paths.cache_dir.join("torrent-staging");
    let mut only = None;
    if let Some(pattern) = args.file {
        if action != TorrentAction::Builtin {
            bail!("--file works only with the built-in client");
        }
        if !args.json {
            eprintln!("reading the file list of {}", hit.raw_title);
        }
        let contents = torrent::list_files(prowlarr, &hit.link, &settings.torrent, &staging)?;
        let found = torrent::find_files(&contents, pattern);
        if found.is_empty() {
            bail!("no file in the torrent matches {pattern:?}; list them with `files`");
        }
        if found.len() > 20 {
            bail!(
                "{} files match {pattern:?}; give a more exact name",
                found.len()
            );
        }
        if !args.json {
            for f in &found {
                eprintln!("  {}", TorrentContents::file_name(f));
            }
        }
        only = Some(found.iter().map(|f| f.index).collect());
    } else if hit.pack && action == TorrentAction::Builtin {
        bail!(
            "{} is a pack of {:.1} GB. Give --file NAME to get one game, or list the files with `files`",
            hit.title,
            hit.size.unwrap_or(0) as f64 / 1e9
        );
    }
    let dir = args
        .dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| settings.target_dir(hit.platform));
    let cancel = AtomicBool::new(false);
    let mut last = 0;
    let json = args.json;
    let outcome = torrent::act(
        action,
        prowlarr,
        &hit.link,
        &hit.title,
        only,
        &dir,
        &paths.cache_dir,
        &settings.torrent,
        &cancel,
        &mut |done, total| {
            if !json && (done >= last + 1_000_000 || done == total) {
                last = done;
                eprint!(
                    "\rtorrent: {:.1} / {:.1} MB",
                    done as f64 / 1e6,
                    total as f64 / 1e6
                );
            }
        },
    )?;
    if !json {
        eprintln!();
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&outcome)?);
        return Ok(());
    }
    match outcome {
        TorrentOutcome::Saved { path, .. } => println!("saved {}", path.display()),
        TorrentOutcome::Downloaded { files } => {
            for f in files {
                println!("saved {}", f.display());
            }
        }
        TorrentOutcome::Opened { app } => println!(
            "opened in {}",
            app.as_deref().unwrap_or("the system's torrent app")
        ),
        TorrentOutcome::SentToProwlarr => {
            println!("sent to Prowlarr's download client")
        }
        TorrentOutcome::Cancelled => println!("cancelled"),
    }
    Ok(())
}

/// Print one setup event for a person.
fn print_event(event: SetupEvent, shown: &std::sync::Mutex<u64>) {
    match event {
        SetupEvent::Begin { step, text } => eprintln!("{}: {text}", step.title()),
        SetupEvent::Bytes { done, total, .. } => {
            let mut shown = shown.lock().unwrap();
            if done >= *shown + 25_000_000 || Some(done) == total {
                *shown = done;
                eprintln!(
                    "  {} / {} MB",
                    done / 1_000_000,
                    total.map_or("?".into(), |t| (t / 1_000_000).to_string())
                );
            }
        }
        SetupEvent::End { step, ok, text } => {
            *shown.lock().unwrap() = 0;
            let mark = if ok { "done" } else { "skipped" };
            eprintln!("{} ({mark}): {text}", step.title())
        }
        SetupEvent::Site { name, state } => match state {
            SiteState::Checking {
                address,
                attempt,
                of,
            } => eprintln!("  {name}: testing {address} ({attempt} of {of})"),
            SiteState::Added => eprintln!("  {name}: added"),
            SiteState::Working => eprintln!("  {name}: works"),
            SiteState::TurnedOn => eprintln!("  {name}: works again, turned on"),
            SiteState::TurnedOff { reason } => eprintln!("  {name}: turned off. {reason}"),
            SiteState::Failed { reason } => eprintln!("  {name}: not added. {reason}"),
        },
    }
}

/// `prowlarr setup|check-sites|connect|status|start|stop`.
pub fn prowlarr(
    sub: &str,
    rest: &[String],
    key: Option<&str>,
    flaresolverr: bool,
    paths: &AppPaths,
    settings: &mut Settings,
    json: bool,
) -> anyhow::Result<()> {
    match sub {
        "setup" | "install" => {
            let shown = std::sync::Mutex::new(0u64);
            let report = managed::install(paths, settings, flaresolverr, &|event| {
                if !json {
                    print_event(event, &shown)
                }
            })?;
            settings.save(&paths.settings_file)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Prowlarr {} runs at {}", report.version, report.url);
                println!("FlareSolverr: {}", report.flaresolverr);
                if !report.indexers_added.is_empty() {
                    println!("indexers added: {}", report.indexers_added.join(", "));
                }
                for f in &report.indexers_failed {
                    println!("indexer not added: {f}");
                }
                println!("Open {} in a browser to add more indexers.", report.url);
            }
            Ok(())
        }
        "check-sites" | "sites" => {
            let shown = std::sync::Mutex::new(0u64);
            let report = managed::check_sites(paths, settings, &|event| {
                if !json {
                    print_event(event, &shown)
                }
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                for f in &report.failed {
                    println!("off: {f}");
                }
                println!("{}", report.summary());
            }
            Ok(())
        }
        "connect" => {
            let url = rest.first().context("connect needs the Prowlarr URL")?;
            let key = key
                .map(str::to_string)
                .or_else(|| std::env::var("ROMFETCHER_PROWLARR_KEY").ok())
                .context(
                    "give the API key with --key, or set ROMFETCHER_PROWLARR_KEY (Prowlarr: Settings > General > API Key)",
                )?;
            romfetcher_core::api::set_setting(settings, "prowlarr.url", url)?;
            settings.prowlarr.api_key = key.trim().to_string();
            let st = managed::status(settings);
            if let Some(e) = st.error {
                bail!("Prowlarr at {url} did not answer: {e}");
            }
            settings.save(&paths.settings_file)?;
            println!(
                "connected to Prowlarr {} at {} ({} torrent indexers)",
                st.version.unwrap_or_default(),
                st.url,
                st.indexers.len()
            );
            Ok(())
        }
        "start" => {
            managed::ensure_running(paths, settings)?;
            println!("Prowlarr runs at {}", settings.prowlarr.url);
            Ok(())
        }
        "stop" => {
            managed::stop(paths);
            println!("stopped");
            Ok(())
        }
        "" | "status" => {
            let st = managed::status(settings);
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
            } else if !st.configured {
                println!(
                    "Prowlarr is not set up. Run `romfetcher-cli prowlarr setup` to install one, or `romfetcher-cli prowlarr connect <url> --key KEY` to use yours."
                );
            } else {
                println!(
                    "Prowlarr at {}{}: {}",
                    st.url,
                    if st.managed { " (managed)" } else { "" },
                    match (&st.version, &st.error) {
                        (Some(v), _) => format!("version {v}"),
                        (_, Some(e)) => format!("no answer ({e})"),
                        _ => "unknown".into(),
                    }
                );
                for i in &st.indexers {
                    println!("  {i}");
                }
                println!("torrent action: {:?}", settings.torrent.action);
                if let Some(app) = torrent::handler() {
                    println!("torrent app for magnet links: {app}");
                }
            }
            Ok(())
        }
        other => {
            bail!("unknown prowlarr command {other:?}; use setup, connect, status, start or stop")
        }
    }
}
