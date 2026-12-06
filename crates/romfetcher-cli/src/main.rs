//! `romfetcher-cli`: ROMFetcher for scripts and AI agents.
//!
//! The CLI and the MCP server use the same settings file, cache and
//! download folders.

mod mcp;
mod quiver_cmd;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anyhow::{Context as _, bail};
use romfetcher_core::api::{self, find_version, game_view};
use romfetcher_core::download::{VersionOutcome, download_version};
use romfetcher_core::{AppPaths, Engine, Settings};

const USAGE: &str = "\
romfetcher-cli: search ROM sites and download games

USAGE:
  romfetcher-cli search <query> [--platform ID] [--limit N] [--json]
  romfetcher-cli download <query> [--platform ID] [--pick ID] [--dir PATH] [--json]
      --pick 3 downloads the best version of result 3; --pick 3.2 its second version.
  romfetcher-cli platforms [--json]
  romfetcher-cli settings [--json]
  romfetcher-cli settings set <key> <value>
      keys: download_dir, regions (for example usa,europe,japan), group_versions,
            sort_by_platform, verify_downloads, platform_dir.<platform id>,
            hide.<betas_and_protos|demos|hacks_and_translations|bad_dumps|unlicensed>,
            source.<internet-archive|vimm|planet-emu>, quiver_data_dir
  romfetcher-cli index [--refresh]

  romfetcher-cli quiver status [--json]      what Quiver Launcher ports need
  romfetcher-cli quiver sync [--all] [--json] [--no-notify]
      get each missing game file, check it against Quiver's checksums and save it
      in Quiver's copy folder; --all includes optional files
  romfetcher-cli quiver watch [--all] [--interval SECONDS] [--no-notify]
      run sync each time the Quiver library changes (keep it running)

  romfetcher-cli mcp                 run the MCP server on stdin and stdout
  romfetcher-cli mcp-config          print an MCP client configuration

With no command, romfetcher-cli runs `quiver watch`.

Set ROMFETCHER_HOME to keep settings and cache in another folder.";

struct Args {
    positional: Vec<String>,
    platform: Option<String>,
    limit: usize,
    pick: Option<String>,
    dir: Option<PathBuf>,
    json: bool,
    refresh: bool,
    all: bool,
    notify: bool,
    interval: u64,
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
        all: false,
        notify: true,
        interval: 5,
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
            "--all" => args.all = true,
            "--no-notify" => args.notify = false,
            "--interval" => {
                args.interval = value()?
                    .parse()
                    .context("--interval needs a number of seconds")?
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
    if let Err(e) = run() {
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

    // With no command (for example when Quiver Launcher starts it), watch
    // Quiver's library and get the files its ports need.
    let (command, quiver_sub) = match command {
        "" => {
            eprintln!("ROMFetcher: run `romfetcher-cli --help` for all commands.");
            ("quiver", "watch")
        }
        c => (c, args.positional.get(1).map(String::as_str).unwrap_or("")),
    };
    match command {
        "quiver" => quiver_cmd::run(
            quiver_sub,
            &paths,
            &settings,
            &quiver_cmd::Options {
                json: args.json,
                include_optional: args.all,
                notify: args.notify && !args.json,
                interval: std::time::Duration::from_secs(args.interval.max(1)),
            },
        ),
        "mcp" => mcp::serve(paths),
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
                println!("{}", serde_json::to_string_pretty(&settings)?);
            }
            if !args.json {
                eprintln!("settings file: {}", paths.settings_file.display());
            }
            Ok(())
        }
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
            if args.json {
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
                        &serde_json::json!({ "results": views, "source_errors": errors })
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
            Ok(())
        }
        "download" => {
            if rest.trim().is_empty() {
                bail!("download needs a query");
            }
            let engine = Engine::new(&paths, &settings);
            let outcome = engine.search(&rest, &settings);
            let groups = api::filter_platform(outcome.groups, args.platform.as_deref());
            let pick = args.pick.as_deref().unwrap_or("1");
            let version = find_version(&groups, pick)
                .with_context(|| format!("no result {pick} for {rest:?}"))?;
            if !args.json {
                eprintln!(
                    "downloading {} ({})",
                    version.best().parsed.display_title,
                    version.label()
                );
            }
            let cancel = AtomicBool::new(false);
            let mut last = 0u64;
            let outcome = download_version(
                version,
                &settings,
                args.dir.as_deref(),
                &cancel,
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
