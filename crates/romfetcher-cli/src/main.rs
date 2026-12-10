//! `romfetcher-cli`: ROMFetcher for scripts and AI agents.
//!
//! The CLI and the MCP server use the same settings file, cache and
//! download folders.

mod mcp;
mod torrent_cmd;

use std::path::PathBuf;

use anyhow::{Context as _, bail};
use romfetcher_core::api::{self, find_version, game_view};
use romfetcher_core::download::{VersionOutcome, download_version_retrying};
use romfetcher_core::{AppPaths, Engine, Settings, managed};

const USAGE: &str = "\
romfetcher-cli: search ROM sites and download games

USAGE:
  romfetcher-cli search <query> [--platform ID] [--limit N] [--json]
  romfetcher-cli download <query> [--platform ID] [--pick ID] [--dir PATH] [--json]
      --pick 3 downloads the best version of result 3; --pick 3.2 its second version.
      --pick t2 saves the .torrent file of torrent 2 (no game data downloads).
      --builtin downloads it with the built-in client, --file NAME gets one file
      from a pack with it, --open opens it in your torrent app, --send sends it
      to Prowlarr's client, --magnet prints its magnet link.
  romfetcher-cli files <query> --pick t2 [--json]   list the files in a torrent
  romfetcher-cli torrent <magnet or .torrent URL> [--file NAME] [--list] [--builtin|--open] [--dir PATH]
      get any torrent with the same actions
  romfetcher-cli platforms [--json]
  romfetcher-cli settings [--json]
  romfetcher-cli settings set <key> <value>
      keys: download_dir, regions (for example usa,europe,japan), group_versions,
            sort_by_platform, verify_downloads, platform_dir.<platform id>,
            hide.<betas_and_protos|demos|hacks_and_translations|bad_dumps|unlicensed>,
            source.<internet-archive|vimm|planet-emu|prowlarr>,
            prowlarr.url, prowlarr.api_key, prowlarr.indexers, prowlarr.min_seeders,
            torrent.action (file|builtin|open|prowlarr), torrent.bind_interface
  romfetcher-cli index [--refresh]
  romfetcher-cli archive sign-in <email>
      sign in to archive.org, for the sets that need a free account. The
      password comes from standard input, for example from a password manager.
      ROMFetcher keeps the sign-in cookie only, not the password.
  romfetcher-cli archive [status|sign-out]

  romfetcher-cli prowlarr setup [--no-flaresolverr]
      install and start a Prowlarr (with FlareSolverr) on this computer, with
      public torrent indexers
  romfetcher-cli prowlarr check-sites
      add new public sites, turn off sites that do not answer and turn on
      again sites that answer
  romfetcher-cli prowlarr connect <url> --key KEY    use your own Prowlarr
  romfetcher-cli prowlarr [status|start|stop]

  romfetcher-cli mcp                 run the MCP server on stdin and stdout
  romfetcher-cli mcp-config          print an MCP client configuration

Set ROMFETCHER_HOME to keep settings and cache in another folder.";

struct Args {
    positional: Vec<String>,
    platform: Option<String>,
    limit: usize,
    pick: Option<String>,
    dir: Option<PathBuf>,
    json: bool,
    refresh: bool,
    file: Option<String>,
    key: Option<String>,
    action: Option<romfetcher_core::settings::TorrentAction>,
    flaresolverr: bool,
    list: bool,
    magnet: bool,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut args = Args {
        positional: Vec::new(),
        platform: None,
        limit: 20,
        pick: None,
        dir: None,
        json: false,
        refresh: false,
        file: None,
        key: None,
        action: None,
        flaresolverr: true,
        list: false,
        magnet: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--platform" | "-p" => args.platform = Some(value()?),
            "--limit" | "-n" => args.limit = value()?.parse().context("--limit needs a number")?,
            "--pick" => args.pick = Some(value()?),
            "--dir" => args.dir = Some(PathBuf::from(value()?)),
            "--json" => args.json = true,
            "--refresh" => args.refresh = true,
            "--file" => args.file = Some(value()?),
            "--key" => args.key = Some(value()?),
            "--open" => args.action = Some(romfetcher_core::settings::TorrentAction::Open),
            "--send" => args.action = Some(romfetcher_core::settings::TorrentAction::Prowlarr),
            "--builtin" => args.action = Some(romfetcher_core::settings::TorrentAction::Builtin),
            "--save" => args.action = Some(romfetcher_core::settings::TorrentAction::File),
            "--no-flaresolverr" => args.flaresolverr = false,
            "--list" => args.list = true,
            "--magnet" => args.magnet = true,
            "-V" | "--version" => {
                println!("romfetcher-cli {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            _ => args.positional.push(a),
        }
    }
    Ok(args)
}

fn main() {
    let result = run();
    // Stop the Prowlarr and FlareSolverr that this run started, unless the
    // user asked for them (`prowlarr setup` or `prowlarr start`).
    let mut args = std::env::args().skip(1);
    let keep = args.next().is_some_and(|c| c == "prowlarr")
        && args
            .next()
            .is_some_and(|s| matches!(s.as_str(), "setup" | "install" | "start"));
    if managed::started_here() && !keep {
        managed::stop(&AppPaths::standard());
    }
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let args = parse_args()?;
    let paths = AppPaths::standard();
    let mut settings = Settings::load(&paths.settings_file)?;
    let command = args.positional.first().map(String::as_str).unwrap_or("");
    let rest = args.positional.get(1..).unwrap_or_default().join(" ");

    match command {
        "mcp" => mcp::serve(paths),
        "prowlarr" => torrent_cmd::prowlarr(
            args.positional.get(1).map(String::as_str).unwrap_or(""),
            args.positional.get(2..).unwrap_or_default(),
            args.key.as_deref(),
            args.flaresolverr,
            &paths,
            &mut settings,
            args.json,
        ),
        "torrent" => {
            let target = args
                .positional
                .get(1)
                .context("torrent needs a magnet link or URL")?;
            let engine = Engine::new(&paths, &settings);
            let hit = torrent_cmd::user_hit(target);
            if args.list {
                return torrent_cmd::files(&engine, &paths, &settings, &hit, args.json);
            }
            torrent_cmd::get(
                &engine,
                &paths,
                &settings,
                &hit,
                &torrent_cmd::TorrentArgs {
                    file: args.file.as_deref(),
                    action: args.action,
                    dir: args.dir.as_deref(),
                    json: args.json,
                },
            )
        }
        "files" => {
            let engine = Engine::new(&paths, &settings);
            let pick = args.pick.as_deref().unwrap_or("t1");
            let outcome = engine.search(&rest, &settings);
            let torrents = api::filter_torrents(outcome.torrents, args.platform.as_deref());
            let hit = api::find_torrent(&torrents, pick)
                .with_context(|| format!("no torrent {pick} for {rest:?}"))?;
            torrent_cmd::files(&engine, &paths, &settings, hit, args.json)
        }
        "mcp-config" => {
            let exe = std::env::current_exe()?;
            let config = serde_json::json!({
                "mcpServers": {
                    "romfetcher": { "command": exe, "args": ["mcp"] }
                }
            });
            println!("{}", serde_json::to_string_pretty(&config)?);
            Ok(())
        }
        "platforms" => {
            let list = api::platforms();
            if args.json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                for p in list {
                    println!("{:<8} {}", p.id, p.name);
                }
            }
            Ok(())
        }
        "settings" => {
            if args.positional.get(1).map(String::as_str) == Some("set") {
                let key = args.positional.get(2).context("settings set needs a key")?;
                let value = args.positional.get(3..).unwrap_or_default().join(" ");
                api::set_setting(&mut settings, key, &value)?;
                settings.save(&paths.settings_file)?;
            }
            if args.json || args.positional.len() == 1 {
                println!("{}", serde_json::to_string_pretty(&settings.redacted())?);
            }
            if !args.json {
                eprintln!("settings file: {}", paths.settings_file.display());
            }
            Ok(())
        }
        "archive" => archive_command(&args),
        "index" => {
            let engine = Engine::new(&paths, &settings);
            let stats = engine.archive.build_index(args.refresh, &|done, total| {
                eprint!("\rindexing archive.org sets: {done}/{total}");
            })?;
            eprintln!();
            println!("{} sets, {} files", stats.items, stats.files);
            for f in stats.failures {
                println!("failed: {f}");
            }
            Ok(())
        }
        "search" => {
            if rest.trim().is_empty() {
                bail!("search needs a query");
            }
            let engine = Engine::new(&paths, &settings);
            let outcome = engine.search(&rest, &settings);
            let groups = api::filter_platform(outcome.groups, args.platform.as_deref());
            let torrents = api::filter_torrents(outcome.torrents, args.platform.as_deref());
            if args.json {
                let torrent_views: Vec<_> = torrents
                    .iter()
                    .take(args.limit)
                    .enumerate()
                    .map(|(i, t)| api::torrent_view(i, t))
                    .collect();
                let views: Vec<_> = groups
                    .iter()
                    .take(args.limit)
                    .enumerate()
                    .map(|(i, g)| game_view(i, g, 5))
                    .collect();
                let errors: Vec<_> = outcome
                    .reports
                    .iter()
                    .filter_map(|r| {
                        r.error
                            .as_ref()
                            .map(|e| format!("{}: {e}", r.source.name()))
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "results": views, "torrents": torrent_views, "source_errors": errors })
                    )?
                );
                return Ok(());
            }
            for r in &outcome.reports {
                match &r.error {
                    Some(e) => eprintln!("# {}: error: {e}", r.source.name()),
                    None => eprintln!(
                        "# {}: {} files in {:.1}s",
                        r.source.name(),
                        r.results,
                        r.elapsed.as_secs_f32()
                    ),
                }
            }
            for (i, g) in groups.iter().enumerate().take(args.limit) {
                let v = g.best();
                println!(
                    "{:>3}. {}  [{}]\n     best: {}  ({} versions; {}{})",
                    i + 1,
                    g.title,
                    g.platform.name(),
                    v.label(),
                    g.versions.len(),
                    g.sources()
                        .iter()
                        .map(|s| s.name())
                        .collect::<Vec<_>>()
                        .join(", "),
                    if v.can_download() {
                        ""
                    } else {
                        "; browser only"
                    }
                );
            }
            torrent_cmd::print_torrents(&torrents, args.limit.min(15));
            Ok(())
        }
        "download" => {
            if rest.trim().is_empty() {
                bail!("download needs a query");
            }
            let engine = Engine::new(&paths, &settings);
            let outcome = engine.search(&rest, &settings);
            let pick = args.pick.as_deref().unwrap_or("1");
            if pick.starts_with('t') {
                let torrents = api::filter_torrents(outcome.torrents, args.platform.as_deref());
                let hit = api::find_torrent(&torrents, pick)
                    .with_context(|| format!("no torrent {pick} for {rest:?}"))?;
                if args.magnet {
                    let p = engine.prowlarr(&settings);
                    let magnet =
                        romfetcher_core::sources::prowlarr::magnet_link(&hit.link, p.as_ref())?;
                    println!("{magnet}");
                    return Ok(());
                }
                return torrent_cmd::get(
                    &engine,
                    &paths,
                    &settings,
                    hit,
                    &torrent_cmd::TorrentArgs {
                        file: args.file.as_deref(),
                        action: args.action,
                        dir: args.dir.as_deref(),
                        json: args.json,
                    },
                );
            }
            let groups = api::filter_platform(outcome.groups, args.platform.as_deref());
            let version = find_version(&groups, pick)
                .with_context(|| format!("no result {pick} for {rest:?}"))?;
            if !args.json {
                eprintln!(
                    "downloading {} ({})",
                    version.best().parsed.display_title,
                    version.label()
                );
            }
            let mut last = 0u64;
            let json = args.json;
            let outcome = download_version_retrying(
                version,
                &settings,
                args.dir.as_deref(),
                &mut |part, done, total| {
                    if !args.json && (done >= last + 2_000_000 || Some(done) == total) {
                        last = done;
                        eprint!(
                            "\rpart {}: {:.1} / {} MB",
                            part + 1,
                            done as f64 / 1e6,
                            total
                                .map(|t| format!("{:.1}", t as f64 / 1e6))
                                .unwrap_or("?".into())
                        );
                    }
                },
                &mut |wait, reason| {
                    if !json {
                        eprintln!(
                            "
{reason}. Next try in {} s.",
                            wait.as_secs()
                        );
                    }
                },
            )?;
            if !args.json {
                eprintln!();
            }
            match outcome {
                VersionOutcome::Saved(files) => {
                    if args.json {
                        println!("{}", serde_json::to_string_pretty(&files)?);
                    } else {
                        for f in files {
                            println!(
                                "saved {}{}",
                                f.path.display(),
                                if f.verified {
                                    " (checksum correct)"
                                } else {
                                    ""
                                }
                            );
                        }
                    }
                }
                VersionOutcome::Cancelled => println!("cancelled"),
            }
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

/// `archive sign-in`, `archive sign-out` and `archive status`.
fn archive_command(args: &Args) -> anyhow::Result<()> {
    use romfetcher_core::sources::archive_login;
    match args
        .positional
        .get(1)
        .map(String::as_str)
        .unwrap_or("status")
    {
        "sign-in" | "login" => {
            let email = args
                .positional
                .get(2)
                .context("archive sign-in needs the email of your archive.org account")?;
            eprintln!("archive.org password (from standard input):");
            let mut password = String::new();
            std::io::stdin().read_line(&mut password)?;
            let password = password.strip_suffix('\n').unwrap_or(&password);
            let password = password.strip_suffix('\r').unwrap_or(password);
            let user = archive_login::sign_in(email, password)?;
            println!("signed in to archive.org as {user}");
        }
        "sign-out" | "logout" => {
            archive_login::sign_out()?;
            println!("signed out of archive.org");
        }
        "status" => match archive_login::current() {
            Some(login) => println!("signed in to archive.org as {}", login.user),
            None => println!("not signed in to archive.org"),
        },
        other => bail!("unknown archive command {other:?}: use sign-in, sign-out or status"),
    }
    Ok(())
}
