//! `romfetcher-cli quiver ...`: get the files that Quiver Launcher ports need.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context as _;
use romfetcher_core::quiver::{self, Need, NeedState, Step};
use romfetcher_core::{AppPaths, Engine, Settings};

pub struct Options {
    pub json: bool,
    pub include_optional: bool,
    pub notify: bool,
    pub interval: Duration,
}

pub fn run(sub: &str, paths: &AppPaths, settings: &Settings, opts: &Options) -> anyhow::Result<()> {
    let dir = quiver::data_dir(settings).context(
        "Quiver Launcher's data folder was not found. Set it with: \
         romfetcher-cli settings set quiver_data_dir <folder>",
    )?;
    match sub {
        "status" | "" => status(&dir, settings, opts),
        "sync" => {
            let engine = Engine::new(paths, settings);
            sync(&dir, &engine, paths, settings, opts, &mut HashMap::new()).map(|_| ())
        }
        "watch" => watch(&dir, paths, settings, opts),
        other => anyhow::bail!("unknown quiver command {other:?}; use status, sync or watch"),
    }
}

fn status(dir: &std::path::Path, settings: &Settings, opts: &Options) -> anyhow::Result<()> {
    let needs = quiver::needs(dir, settings)?;
    if opts.json {
        println!("{}", serde_json::to_string_pretty(&needs)?);
        return Ok(());
    }
    eprintln!("Quiver data: {}", dir.display());
    if needs.is_empty() {
        println!("No app in your Quiver library asks for a game file.");
    }
    for n in &needs {
        println!("{}  [{}]  {}", n.app_name, n.platform.name(), describe(n));
    }
    Ok(())
}

pub fn describe(n: &Need) -> String {
    let what = format!(
        "{}{}",
        n.setup.label,
        if n.required { "" } else { " (optional)" }
    );
    match &n.state {
        NeedState::Given { path } => format!("{what}: Quiver has it ({path})"),
        NeedState::Ready { path } => {
            format!(
                "{what}: ready at {} (Quiver takes it at Play)",
                path.display()
            )
        }
        NeedState::Missing => format!("{what}: missing"),
        NeedState::Wrong { reason } => format!("{what}: Quiver says the copy is wrong ({reason})"),
        NeedState::Unsupported { reason } => format!("{what}: not supported ({reason})"),
    }
}

/// Fetch every missing file once. `failed` keeps needs that failed, so that
/// `watch` does not retry them on every pass.
fn sync(
    dir: &std::path::Path,
    engine: &Engine,
    paths: &AppPaths,
    settings: &Settings,
    opts: &Options,
    failed: &mut HashMap<String, Instant>,
) -> anyhow::Result<usize> {
    let needs = quiver::needs(dir, settings)?;
    let todo: Vec<&Need> = needs
        .iter()
        .filter(|n| n.wants_download() && (n.required || opts.include_optional))
        .filter(|n| {
            failed
                .get(&key(n))
                .is_none_or(|at| at.elapsed() > Duration::from_secs(3600))
        })
        .collect();
    if todo.is_empty() {
        if !opts.json {
            eprintln!(
                "Nothing to get: every Quiver port has its file, or needs one that ROMFetcher cannot get."
            );
        }
        return Ok(0);
    }
    let staging = paths.cache_dir.join("quiver-staging");
    let cancel = AtomicBool::new(false);
    let mut results = Vec::new();
    let mut fetched = 0;
    for need in todo {
        let title = format!("{}: {}", need.app_name, need.setup.label);
        if !opts.json {
            eprintln!("Getting {title}");
        }
        notify(opts, "Getting a game file for Quiver", &title);
        let mut last = Instant::now();
        let result = quiver::fetch(need, engine, settings, &staging, &cancel, &mut |step| {
            if opts.json {
                return;
            }
            match step {
                Step::Trying {
                    candidate,
                    index,
                    total,
                } => eprintln!("  trying {}/{}: {candidate}", index + 1, total),
                Step::Bytes { done, total } => {
                    if last.elapsed() > Duration::from_millis(250) || Some(done) == total {
                        last = Instant::now();
                        eprint!(
                            "\r  {:.1} / {} MB   ",
                            done as f64 / 1e6,
                            total
                                .map(|t| format!("{:.1}", t as f64 / 1e6))
                                .unwrap_or_else(|| "?".into())
                        );
                    }
                }
                Step::NoMatch { candidate } => {
                    eprintln!("\n  {candidate}: no file with Quiver's checksum")
                }
            }
        });
        match result {
            Ok(f) => {
                fetched += 1;
                failed.remove(&key(need));
                if !opts.json {
                    eprintln!("\n  saved {} ({})", f.path.display(), f.checksum);
                }
                notify(
                    opts,
                    "Game file ready for Quiver",
                    &format!(
                        "{}\nQuiver finds it when you press Play.\n{}",
                        need.app_name,
                        f.path.display()
                    ),
                );
                results.push(serde_json::json!({
                    "app": need.app_name, "file": need.setup.label, "ok": true,
                    "path": f.path, "checksum": f.checksum, "from": f.from
                }));
            }
            Err(e) => {
                failed.insert(key(need), Instant::now());
                if !opts.json {
                    eprintln!("\n  could not get it: {e:#}");
                }
                notify(
                    opts,
                    "ROMFetcher could not get a game file",
                    &format!("{title}\n{e:#}"),
                );
                results.push(serde_json::json!({
                    "app": need.app_name, "file": need.setup.label, "ok": false,
                    "error": format!("{e:#}")
                }));
            }
        }
    }
    if opts.json {
        println!("{}", serde_json::to_string_pretty(&results)?);
    }
    Ok(fetched)
}

fn key(n: &Need) -> String {
    format!("{}/{}", n.app_id, n.setup.id)
}

/// Run `sync` when Quiver's files change, and once an hour.
fn watch(
    dir: &std::path::Path,
    paths: &AppPaths,
    settings: &Settings,
    opts: &Options,
) -> anyhow::Result<()> {
    let engine = Engine::new(paths, settings);
    eprintln!(
        "Watching Quiver Launcher ({}). Stop with Ctrl+C.",
        dir.display()
    );
    let mut failed = HashMap::new();
    let mut seen: Option<Vec<Option<SystemTime>>> = None;
    let mut last_run = Instant::now();
    loop {
        let now = stamps(dir);
        if seen.as_ref() != Some(&now) || last_run.elapsed() > Duration::from_secs(3600) {
            seen = Some(now);
            last_run = Instant::now();
            // Settings can change while watching (the CLI or MCP server).
            let settings =
                Settings::load(&paths.settings_file).unwrap_or_else(|_| settings.clone());
            if let Err(e) = sync(dir, &engine, paths, &settings, opts, &mut failed) {
                eprintln!("error: {e:#}");
            }
        }
        std::thread::sleep(opts.interval);
    }
}

fn stamps(dir: &std::path::Path) -> Vec<Option<SystemTime>> {
    [
        "library.json",
        "installs.json",
        "catalog.json",
        "settings.json",
    ]
    .iter()
    .map(|f| {
        std::fs::metadata(PathBuf::from(dir).join(f))
            .and_then(|m| m.modified())
            .ok()
    })
    .collect()
}

fn notify(opts: &Options, summary: &str, body: &str) {
    if !opts.notify {
        return;
    }
    let _ = notify_rust::Notification::new()
        .appname("ROMFetcher")
        .summary(summary)
        .body(body)
        .show();
}
