//! A Prowlarr (and FlareSolverr) that ROMFetcher installs and runs itself,
//! for users who do not have their own Prowlarr server.
//!
//! Prowlarr comes from its GitHub releases and listens on 127.0.0.1 only.
//! FlareSolverr gets past Cloudflare checks on some indexers. ROMFetcher
//! runs the FlareSolverr program from its GitHub releases (Windows and Linux
//! x64). FlareSolverr has no macOS program, so on macOS ROMFetcher runs its
//! Python source with a Python from uv and Chrome for Testing. Everything
//! stays in ROMFetcher's own data folder.

use std::hash::{BuildHasher, Hasher};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde::Serialize;
use serde_json::{Value, json};

use crate::settings::{AppPaths, ProwlarrSettings, Settings};
use crate::sources::prowlarr::Prowlarr;

/// Not Prowlarr's default port (9697), so that ROMFetcher's Prowlarr and a
/// Prowlarr that the user runs do not collide.
pub const PORT: u16 = 19697;
/// The port of ROMFetcher 0.0.1 test builds. Settings with it move to `PORT`.
pub const OLD_PORT: u16 = 9697;
pub const FLARESOLVERR_PORT: u16 = 8192;

/// The time between two automatic site checks.
pub const SITE_CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

struct Layout {
    root: PathBuf,
    bin: PathBuf,
    data: PathBuf,
    flaresolverr: PathBuf,
}

fn layout(paths: &AppPaths) -> Layout {
    let root = paths.data_dir.join("prowlarr");
    Layout {
        bin: root.join("bin"),
        data: root.join("data"),
        flaresolverr: root.join("flaresolverr"),
        root,
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn prowlarr_exe(l: &Layout) -> PathBuf {
    // On Windows, Prowlarr.exe is the tray program; the console program
    // runs without an icon.
    let name = if cfg!(windows) {
        "Prowlarr.Console"
    } else {
        "Prowlarr"
    };
    l.bin.join("Prowlarr").join(exe(name))
}

/// A full path with the system's own separators: Prowlarr refuses mixed
/// separators on Windows.
fn native(path: &Path) -> String {
    let p = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = p.to_string_lossy().into_owned();
    if cfg!(windows) {
        text.replace('/', "\\")
    } else {
        text
    }
}

fn flaresolverr_exe(l: &Layout) -> PathBuf {
    l.flaresolverr
        .join("flaresolverr")
        .join(exe("flaresolverr"))
}

/// How ROMFetcher runs FlareSolverr on this system.
#[derive(Clone, Copy)]
enum FlareKind {
    /// FlareSolverr's own program from its GitHub releases. The value is the
    /// end of the release file name.
    Program(&'static str),
    /// FlareSolverr's Python source, with a Python from uv and Chrome for
    /// Testing. FlareSolverr has no program for these systems.
    Source(SourcePlatform),
}

#[derive(Clone, Copy)]
struct SourcePlatform {
    /// The uv release target, for example `aarch64-apple-darwin`.
    uv: &'static str,
    /// The Chrome for Testing platform, for example `mac-arm64`.
    chrome: &'static str,
}

fn flare_kind() -> Option<FlareKind> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some(FlareKind::Program("windows_x64.zip")),
        ("linux", "x86_64") => Some(FlareKind::Program("linux_x64.tar.gz")),
        ("macos", "aarch64") => Some(FlareKind::Source(SourcePlatform {
            uv: "aarch64-apple-darwin",
            chrome: "mac-arm64",
        })),
        ("macos", "x86_64") => Some(FlareKind::Source(SourcePlatform {
            uv: "x86_64-apple-darwin",
            chrome: "mac-x64",
        })),
        _ => None,
    }
}

/// The files of a FlareSolverr that runs from its source.
struct SourceFiles {
    uv: PathBuf,
    python_dir: PathBuf,
    cache: PathBuf,
    venv: PathBuf,
    python: PathBuf,
    source: PathBuf,
    launcher: PathBuf,
    chrome_dir: PathBuf,
    chrome: PathBuf,
    driver_dir: PathBuf,
    chromedriver: PathBuf,
    /// undetected-chromedriver's own folder. Without it, undetected-chromedriver
    /// shares a folder in the home folder with other programs.
    uc_data: PathBuf,
}

fn source_files(l: &Layout, p: SourcePlatform) -> SourceFiles {
    let d = &l.flaresolverr;
    let venv = d.join("venv");
    let source = d.join("source");
    let chrome_dir = d.join("chrome");
    let driver_dir = d.join("chromedriver");
    let chrome = if p.chrome.starts_with("mac") {
        chrome_dir
            .join(format!("chrome-{}", p.chrome))
            .join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
    } else {
        chrome_dir
            .join(format!("chrome-{}", p.chrome))
            .join("chrome")
    };
    SourceFiles {
        uv: d.join("uv").join("uv"),
        python_dir: d.join("python"),
        cache: d.join("uv-cache"),
        python: venv.join("bin").join("python"),
        venv,
        launcher: source.join("src").join("romfetcher_start.py"),
        source,
        chromedriver: driver_dir
            .join(format!("chromedriver-{}", p.chrome))
            .join("chromedriver"),
        chrome,
        chrome_dir,
        driver_dir,
        uc_data: d.join("uc-data"),
    }
}

/// ROMFetcher writes this file into FlareSolverr's source folder and starts
/// it in place of `flaresolverr.py`.
const LAUNCHER: &str = r#"# ROMFetcher writes and starts this file. It runs FlareSolverr with the
# Chrome and ChromeDriver that ROMFetcher installed, in ROMFetcher's own
# folder. Chrome runs in its own headless mode, so no Xvfb is necessary.
import os
import runpy
import subprocess
import sys

here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, here)

import utils
import undetected_chromedriver
from undetected_chromedriver import dprocess
from undetected_chromedriver.patcher import Patcher


def start_detached(executable, *args):
    # undetected-chromedriver gives Chrome stdout and stderr pipes, and closes
    # them at once. Chrome on macOS writes to stderr at start, before it
    # ignores SIGPIPE, so it stops. Here a shell starts Chrome in the
    # background with no pipes. Chrome then gets a new parent and leaves no
    # zombie process.
    out = subprocess.run(
        ["/bin/sh", "-c", '"$@" </dev/null >/dev/null 2>&1 & echo $!', "sh", executable, *args],
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        check=True,
        start_new_session=True,
    )
    pid = int(out.stdout.strip())
    dprocess.REGISTERED.append(pid)
    return pid


undetected_chromedriver.start_detached = start_detached


class ChromeOptions(undetected_chromedriver.ChromeOptions):
    # With the "normal" strategy, ChromeDriver sometimes waits for ad frames
    # long after the page is complete, and the request times out. "eager"
    # returns when the page's HTML is ready. FlareSolverr then waits for a
    # Cloudflare check with its own polls.
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.page_load_strategy = "eager"


undetected_chromedriver.ChromeOptions = ChromeOptions

Patcher.data_path = os.environ["ROMFETCHER_UC_DATA"]
os.makedirs(Patcher.data_path, exist_ok=True)
driver = os.environ["ROMFETCHER_CHROMEDRIVER"]
patcher = Patcher(executable_path=driver)
if not patcher.is_binary_patched(driver):
    patcher.patch_exe()
    if sys.platform == "darwin":
        # macOS stops a changed program that has no valid signature.
        subprocess.run(["codesign", "--force", "--sign", "-", driver], check=True)
utils.CHROME_EXE_PATH = os.environ["ROMFETCHER_CHROME"]
utils.PATCHED_DRIVER_PATH = driver
utils.start_xvfb_display = lambda: None
runpy.run_path(os.path.join(here, "flaresolverr.py"), run_name="__main__")
"#;

/// True when ROMFetcher's FlareSolverr is installed.
fn flaresolverr_installed(l: &Layout) -> bool {
    match flare_kind() {
        Some(FlareKind::Program(_)) => flaresolverr_exe(l).exists(),
        Some(FlareKind::Source(p)) => {
            let f = source_files(l, p);
            [&f.python, &f.launcher, &f.chrome, &f.chromedriver]
                .iter()
                .all(|path| path.exists())
        }
        None => false,
    }
}

/// The command that starts ROMFetcher's FlareSolverr.
fn flaresolverr_command(l: &Layout) -> Option<Command> {
    if !flaresolverr_installed(l) {
        return None;
    }
    let mut cmd = match flare_kind()? {
        FlareKind::Program(_) => {
            let fs_exe = flaresolverr_exe(l);
            let mut cmd = Command::new(&fs_exe);
            if let Some(lib) = newer_system_nssutil(&fs_exe) {
                cmd.env("LD_PRELOAD", lib);
            }
            // undetected-chromedriver keeps its ChromeDriver in
            // ~/.local/share/undetected_chromedriver, which all programs
            // share. When another program runs a ChromeDriver from there,
            // FlareSolverr cannot replace the file ("Text file busy") and
            // stops. A home folder of its own keeps that file apart.
            if cfg!(target_os = "linux") {
                let home = l.flaresolverr.join("home");
                let _ = std::fs::create_dir_all(&home);
                cmd.env("HOME", home);
            }
            cmd
        }
        FlareKind::Source(p) => {
            let f = source_files(l, p);
            let mut cmd = Command::new(&f.python);
            cmd.arg(&f.launcher)
                .current_dir(f.source.join("src"))
                .env("ROMFETCHER_CHROME", &f.chrome)
                .env("ROMFETCHER_CHROMEDRIVER", &f.chromedriver)
                .env("ROMFETCHER_UC_DATA", &f.uc_data)
                .env("PYTHONDONTWRITEBYTECODE", "1");
            cmd
        }
    };
    cmd.env("PORT", FLARESOLVERR_PORT.to_string())
        .env("HOST", "127.0.0.1")
        .env("HEADLESS", "true");
    Some(cmd)
}

#[derive(Debug, Serialize)]
pub struct SetupReport {
    pub url: String,
    pub version: String,
    /// How FlareSolverr runs, or why it does not.
    pub flaresolverr: String,
    pub indexers_added: Vec<String>,
    pub indexers_failed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub configured: bool,
    pub managed: bool,
    pub url: String,
    pub version: Option<String>,
    pub error: Option<String>,
    pub indexers: Vec<String>,
}

/// One part of the setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    Prowlarr,
    FlareSolverr,
    Start,
    Sites,
}

impl Step {
    pub const ALL: [Step; 4] = [Step::Prowlarr, Step::FlareSolverr, Step::Start, Step::Sites];

    pub fn title(self) -> &'static str {
        match self {
            Step::Prowlarr => "Download Prowlarr",
            Step::FlareSolverr => "Download FlareSolverr",
            Step::Start => "Start Prowlarr and FlareSolverr",
            Step::Sites => "Torrent sites",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum SiteState {
    /// Prowlarr tests the site at this address.
    Checking {
        address: String,
        attempt: usize,
        of: usize,
    },
    Added,
    /// The site was on and it answers.
    Working,
    /// The site was off, and it answers now: it is on again.
    TurnedOn,
    /// The site did not answer, so it is off now.
    TurnedOff {
        reason: String,
    },
    /// The site was not added.
    Failed {
        reason: String,
    },
}

/// Progress from [`install`].
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum SetupEvent {
    /// A step starts, or tells what it does now.
    Begin { step: Step, text: String },
    /// Bytes that a download step received.
    Bytes {
        step: Step,
        done: u64,
        total: Option<u64>,
    },
    /// A step is complete. When `ok` is false, the step failed or was
    /// skipped, but the setup continues.
    End { step: Step, ok: bool, text: String },
    /// A torrent site changed state.
    Site { name: String, state: SiteState },
}

/// The longest time that the setup tries the addresses of one site.
const SITE_LIMIT: Duration = Duration::from_secs(150);

pub fn status(settings: &Settings) -> Status {
    let mut st = Status {
        configured: settings.prowlarr.configured(),
        managed: settings.prowlarr.managed,
        url: settings.prowlarr.url.clone(),
        version: None,
        error: None,
        indexers: Vec::new(),
    };
    if let Some(p) = Prowlarr::new(&settings.prowlarr) {
        match p.status() {
            Ok(v) => {
                st.version = Some(v);
                if let Ok(list) = p.indexers() {
                    st.indexers = list
                        .into_iter()
                        .filter(|i| i.enable && i.protocol == "torrent")
                        .map(|i| format!("{} ({})", i.name, i.id))
                        .collect();
                }
            }
            Err(e) => st.error = Some(format!("{e:#}")),
        }
    }
    st
}

/// Install (or update) Prowlarr and FlareSolverr, start them, add indexers
/// and save the connection in the settings. `on` gets the progress; it can
/// be called from more than one thread.
pub fn install(
    paths: &AppPaths,
    settings: &mut Settings,
    with_flaresolverr: bool,
    on: &(dyn Fn(SetupEvent) + Sync),
) -> anyhow::Result<SetupReport> {
    let l = layout(paths);
    std::fs::create_dir_all(&l.data)?;
    stop(paths);
    let begin = |step, text: &str| {
        on(SetupEvent::Begin {
            step,
            text: text.to_string(),
        })
    };
    let end = |step, ok, text: &str| {
        on(SetupEvent::End {
            step,
            ok,
            text: text.to_string(),
        })
    };

    begin(Step::Prowlarr, "Getting the latest release from GitHub");
    let (asset, url) = release_asset("Prowlarr/Prowlarr", &prowlarr_asset_suffix()?)?;
    let version_text = asset
        .strip_prefix("Prowlarr.master.")
        .and_then(|v| v.split(".windows").next())
        .and_then(|v| v.split(".linux").next())
        .and_then(|v| v.split(".osx").next())
        .unwrap_or(&asset)
        .to_string();
    let marker = l.root.join("installed.txt");
    let installed = std::fs::read_to_string(&marker).unwrap_or_default();
    if installed.trim() == asset && prowlarr_exe(&l).exists() {
        end(
            Step::Prowlarr,
            true,
            &format!("Version {version_text} is already installed"),
        );
    } else {
        begin(
            Step::Prowlarr,
            &format!("Downloading version {version_text}"),
        );
        let archive = download_to(&url, &l.root.join(&asset), &mut |done, total| {
            on(SetupEvent::Bytes {
                step: Step::Prowlarr,
                done,
                total,
            })
        })?;
        begin(Step::Prowlarr, "Unpacking");
        let _ = std::fs::remove_dir_all(&l.bin);
        extract(&archive, &l.bin)?;
        let _ = std::fs::remove_file(&archive);
        std::fs::write(&marker, &asset)?;
        end(
            Step::Prowlarr,
            true,
            &format!("Version {version_text} installed"),
        );
    }

    let key = match read_api_key(&l.data) {
        Some(k) => k,
        None => {
            let k = random_key();
            write_config(&l.data, &k)?;
            k
        }
    };
    settings.prowlarr = ProwlarrSettings {
        url: format!("http://127.0.0.1:{PORT}"),
        api_key: key,
        managed: true,
        ..settings.prowlarr.clone()
    };

    let mut flaresolverr = if with_flaresolverr {
        install_flaresolverr(&l, on)
    } else {
        "not installed (setup without FlareSolverr)".to_string()
    };
    let mut flare_ok = !flaresolverr.starts_with("not");
    if !flare_ok {
        end(Step::FlareSolverr, false, &sentence_case(&flaresolverr));
    }

    begin(Step::Start, "Starting Prowlarr");
    start(&l, settings)?;
    let client = Prowlarr::new(&settings.prowlarr).context("Prowlarr settings are not complete")?;
    let version = wait_ready(&client, Duration::from_secs(120))?;
    if flare_ok {
        begin(Step::Start, "Waiting for FlareSolverr to start its browser");
        if let Err(e) = wait_flaresolverr(Duration::from_secs(120)) {
            flaresolverr = format!("not running: {e:#}");
            flare_ok = false;
        }
    }
    end(
        Step::Start,
        true,
        &if flare_ok {
            "Prowlarr and FlareSolverr are running".to_string()
        } else {
            "Prowlarr is running (FlareSolverr is not)".to_string()
        },
    );

    begin(Step::Sites, "Prowlarr tests each site before it adds it");
    let sites = configure(&client, flare_ok, on)?;
    mark_sites_checked(&l);
    end(Step::Sites, sites.on() > 0, &sites.summary());
    Ok(SetupReport {
        url: settings.prowlarr.url.clone(),
        version,
        flaresolverr,
        indexers_added: sites.added,
        indexers_failed: sites.failed,
    })
}

fn sentence_case(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// True when the managed Prowlarr is set up and its sites were not checked
/// in the last [`SITE_CHECK_EVERY`].
pub fn sites_check_due(paths: &AppPaths, settings: &Settings) -> bool {
    if !settings.prowlarr.managed {
        return false;
    }
    let file = layout(paths).root.join("sites-checked.txt");
    let last = std::fs::read_to_string(file)
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .unwrap_or(0);
    unix_now().saturating_sub(last) >= SITE_CHECK_EVERY.as_secs()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn mark_sites_checked(l: &Layout) {
    let _ = std::fs::write(l.root.join("sites-checked.txt"), unix_now().to_string());
}

/// Check the sites of the managed Prowlarr: add new sites that match
/// [`wanted_definition`], turn off sites that do not answer, and turn on
/// again sites that answer. Starts Prowlarr when it does not run.
pub fn check_sites(
    paths: &AppPaths,
    settings: &Settings,
    on: &(dyn Fn(SetupEvent) + Sync),
) -> anyhow::Result<SitesReport> {
    anyhow::ensure!(
        settings.prowlarr.managed,
        "ROMFetcher does not manage this Prowlarr"
    );
    on(SetupEvent::Begin {
        step: Step::Sites,
        text: "Starting Prowlarr".into(),
    });
    ensure_running(paths, settings)?;
    let l = layout(paths);
    let flare_ok = flaresolverr_installed(&l) && wait_flaresolverr(Duration::from_secs(90)).is_ok();
    let client = Prowlarr::new(&settings.prowlarr).context("Prowlarr is not set up")?;
    on(SetupEvent::Begin {
        step: Step::Sites,
        text: "Prowlarr tests each site".into(),
    });
    let sites = configure(&client, flare_ok, on)?;
    mark_sites_checked(&l);
    on(SetupEvent::End {
        step: Step::Sites,
        ok: sites.on() > 0,
        text: sites.summary(),
    });
    Ok(sites)
}

/// Start the managed Prowlarr (and FlareSolverr) when it does not answer.
pub fn ensure_running(paths: &AppPaths, settings: &Settings) -> anyhow::Result<()> {
    if !settings.prowlarr.managed {
        return Ok(());
    }
    // Searches that run at the same time start the programs only once.
    static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    let client = Prowlarr::new(&settings.prowlarr).context("Prowlarr is not set up")?;
    if client.status().is_ok() {
        return Ok(());
    }
    if port_answers(PORT) {
        anyhow::bail!(
            "another program uses port {PORT}, so ROMFetcher cannot start its Prowlarr. \
             Close the other program (for example a second ROMFetcher), then try again"
        );
    }
    let l = layout(paths);
    start(&l, settings)?;
    wait_ready(&client, Duration::from_secs(60)).map(|_| ())
}

/// True when this process started Prowlarr or FlareSolverr. A command-line
/// run stops them again when it ends.
pub fn started_here() -> bool {
    STARTED_HERE.load(std::sync::atomic::Ordering::Relaxed)
}

static STARTED_HERE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True when a program accepts connections on this local port.
fn port_answers(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// Stop the managed processes.
pub fn stop(paths: &AppPaths) {
    let l = layout(paths);
    let mut pids = Vec::new();
    for name in ["prowlarr.pid", "flaresolverr.pid"] {
        let file = l.root.join(name);
        if let Ok(text) = std::fs::read_to_string(&file) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                pids.push(pid);
            }
            let _ = std::fs::remove_file(file);
        }
    }
    #[cfg(windows)]
    for pid in pids {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    unix_stop(&l.root, &pids);
}

/// Stop each process and its process group, and every other process whose
/// command line names ROMFetcher's folder. FlareSolverr's Chrome for Testing
/// runs in process groups of its own, so the group signal does not reach it.
/// Prowlarr can ignore SIGTERM on macOS, so a process that still runs after
/// 5 seconds gets SIGKILL. A pid from a pid file whose command line does not
/// name ROMFetcher's folder is not ROMFetcher's (its number was used again)
/// and is not touched.
#[cfg(unix)]
fn unix_stop(root: &Path, pids: &[u32]) {
    // A command line can show the folder as given or with symbolic links
    // resolved (macOS shows /var/folders as /private/var/folders).
    let mut roots = vec![root.to_string_lossy().into_owned()];
    if let Ok(real) = std::fs::canonicalize(root) {
        let real = real.to_string_lossy().into_owned();
        if !roots.contains(&real) {
            roots.push(real);
        }
    }
    let names_root = |command: &str| roots.iter().any(|r| command.contains(r.as_str()));
    let groups: Vec<libc::pid_t> = pids
        .iter()
        .filter(|pid| {
            Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "command="])
                .output()
                .is_ok_and(|out| names_root(&String::from_utf8_lossy(&out.stdout)))
        })
        .filter_map(|pid| libc::pid_t::try_from(*pid).ok())
        .collect();
    let me = libc::pid_t::try_from(std::process::id()).unwrap_or(0);
    let others: Vec<libc::pid_t> = Command::new("ps")
        .args(["-axo", "pid=,command="])
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| {
                    let (pid, command) = line.trim_start().split_once(' ')?;
                    let pid = pid.parse::<libc::pid_t>().ok()?;
                    (pid != me && !groups.contains(&pid) && names_root(command)).then_some(pid)
                })
                .collect()
        })
        .unwrap_or_default();
    let all: Vec<libc::pid_t> = groups.iter().chain(&others).copied().collect();
    let signal_all = |signal| {
        // Each program from a pid file runs in its own process group, whose
        // number is its pid.
        for &pid in &groups {
            unsafe {
                if libc::kill(-pid, signal) != 0 {
                    libc::kill(pid, signal);
                }
            }
        }
        for &pid in &others {
            unsafe {
                libc::kill(pid, signal);
            }
        }
    };
    let running = |pid: libc::pid_t| unsafe {
        // Collect the exit status of a child of this process; else it stays
        // as a zombie, which kill(pid, 0) still finds.
        let mut status = 0;
        libc::waitpid(pid, &mut status, libc::WNOHANG);
        libc::kill(pid, 0) == 0
    };
    signal_all(libc::SIGTERM);
    let deadline = Instant::now() + Duration::from_secs(5);
    while all.iter().any(|&pid| running(pid)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    if all.iter().any(|&pid| running(pid)) {
        signal_all(libc::SIGKILL);
    }
}

/// True when FlareSolverr runs, or ROMFetcher can start it.
pub fn flaresolverr_available(paths: &AppPaths) -> bool {
    flaresolverr_installed(&layout(paths)) || port_answers(FLARESOLVERR_PORT)
}

/// Start ROMFetcher's FlareSolverr when it does not run, and wait until it
/// answers. Prowlarr is not started.
pub fn ensure_flaresolverr(paths: &AppPaths) -> anyhow::Result<()> {
    static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if port_answers(FLARESOLVERR_PORT) {
        return wait_flaresolverr(Duration::from_secs(120));
    }
    let l = layout(paths);
    anyhow::ensure!(
        flaresolverr_installed(&l),
        "FlareSolverr is not installed. Turn on torrent search once to install it"
    );
    spawn_flaresolverr(&l);
    wait_flaresolverr(Duration::from_secs(120))
}

/// Start the installed FlareSolverr. A FlareSolverr that already runs is
/// used as it is.
fn spawn_flaresolverr(l: &Layout) {
    if port_answers(FLARESOLVERR_PORT) {
        return;
    }
    if let Some(cmd) = flaresolverr_command(l)
        && let Ok(child) = spawn_detached(cmd, &l.root.join("flaresolverr.log"))
    {
        STARTED_HERE.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::write(l.root.join("flaresolverr.pid"), child.to_string());
    }
}

fn start(l: &Layout, settings: &Settings) -> anyhow::Result<()> {
    let _ = settings;
    spawn_flaresolverr(l);
    let exe = prowlarr_exe(l);
    if !exe.exists() {
        anyhow::bail!("Prowlarr is not installed; run `romfetcher-cli prowlarr setup`");
    }
    set_config_port(&l.data);
    let mut cmd = Command::new(&exe);
    // Prowlarr stops when another Prowlarr runs, for example one that the
    // user installed. `-nosingleinstancecheck` lets both run.
    cmd.arg("-nobrowser")
        .arg("-nosingleinstancecheck")
        .arg(format!("-data={}", native(&l.data)));
    // Prowlarr (.NET) stops at start when the ICU library is missing, which
    // is the case on some small Linux systems. Invariant mode needs no ICU.
    if cfg!(target_os = "linux") && !has_icu() {
        cmd.env("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT", "1");
    }
    let pid = spawn_detached(cmd, &l.root.join("prowlarr.log"))?;
    STARTED_HERE.store(true, std::sync::atomic::Ordering::Relaxed);
    std::fs::write(l.root.join("prowlarr.pid"), pid.to_string())?;
    Ok(())
}

fn spawn_detached(mut cmd: Command, log: &Path) -> anyhow::Result<u32> {
    let out = std::fs::File::create(log)?;
    cmd.stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Windows gives a child every inheritable handle. Without this, the
        // long-running child keeps this program's console pipes open, and a
        // shell that reads them waits for ever.
        unsafe extern "system" {
            fn GetStdHandle(n: u32) -> *mut core::ffi::c_void;
            fn SetHandleInformation(h: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
        }
        const HANDLE_FLAG_INHERIT: u32 = 1;
        for n in [-10i32, -11, -12] {
            // STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE
            unsafe {
                let h = GetStdHandle(n as u32);
                if !h.is_null() && h as isize != -1 {
                    SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
                }
            }
        }
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // A new process group, so that Ctrl+C in the terminal does not stop it.
        cmd.process_group(0);
        // A child gets the signal mask of the thread that starts it. The
        // window starts the programs from a background thread that blocks
        // most signals, and a blocked SIGTERM does not stop Prowlarr or
        // FlareSolverr. Clear the mask so that SIGTERM works.
        unsafe {
            cmd.pre_exec(|| {
                let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
                libc::sigemptyset(set.as_mut_ptr());
                match libc::pthread_sigmask(libc::SIG_SETMASK, set.as_ptr(), std::ptr::null_mut()) {
                    0 => Ok(()),
                    e => Err(std::io::Error::from_raw_os_error(e)),
                }
            });
        }
    }
    let child = cmd.spawn().context("could not start the program")?;
    Ok(child.id())
}

fn wait_flaresolverr(limit: Duration) -> anyhow::Result<()> {
    let start = Instant::now();
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    loop {
        let ok = client
            .get(format!("http://127.0.0.1:{FLARESOLVERR_PORT}/"))
            .send()
            .is_ok_and(|r| r.status().is_success());
        if ok {
            return Ok(());
        }
        if start.elapsed() > limit {
            anyhow::bail!(
                "FlareSolverr did not start; see flaresolverr.log in ROMFetcher's data folder"
            );
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn wait_ready(client: &Prowlarr, limit: Duration) -> anyhow::Result<String> {
    let start = Instant::now();
    loop {
        match client.status() {
            Ok(v) => return Ok(v),
            Err(e) if start.elapsed() > limit => {
                return Err(e).context(
                    "Prowlarr did not start; see prowlarr.log in ROMFetcher's data folder",
                );
            }
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}

/// FlareSolverr's Linux program bundles an old NSS (`libnssutil3.so`). On
/// new Linux systems, Chrome mixes it with the newer system NSS and stops on
/// every HTTPS page (FlareSolverr issue 1825). The fix is to load the system
/// `libnssutil3.so` first. This gives its path when the system copy is newer
/// than the bundled copy.
fn newer_system_nssutil(fs_exe: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let bundled = fs_exe.parent()?.join("_internal").join("libnssutil3.so");
    let bundled_version = nssutil_version(&std::fs::read(bundled).ok()?)?;
    [
        "/usr/lib/x86_64-linux-gnu/libnssutil3.so",
        "/usr/lib64/libnssutil3.so",
        "/usr/lib/libnssutil3.so",
        "/lib/x86_64-linux-gnu/libnssutil3.so",
    ]
    .iter()
    .map(PathBuf::from)
    .find_map(|path| {
        let version = nssutil_version(&std::fs::read(&path).ok()?)?;
        (version > bundled_version).then_some(path)
    })
}

/// The highest `NSSUTIL_3.<n>` symbol version in a libnssutil3 file.
fn nssutil_version(bytes: &[u8]) -> Option<u32> {
    let marker = b"NSSUTIL_3.";
    bytes
        .windows(marker.len())
        .enumerate()
        .filter(|(_, w)| *w == marker)
        .filter_map(|(i, _)| {
            let digits: String = bytes[i + marker.len()..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .map(|b| *b as char)
                .collect();
            digits.parse().ok()
        })
        .max()
}

/// True when the ICU library is in a usual library folder.
fn has_icu() -> bool {
    [
        "/usr/lib",
        "/usr/lib64",
        "/lib",
        "/lib64",
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/local/lib",
    ]
    .iter()
    .filter_map(|dir| std::fs::read_dir(dir).ok())
    .flatten()
    .flatten()
    .any(|e| e.file_name().to_string_lossy().starts_with("libicuuc.so"))
}

/// True when ROMFetcher can install FlareSolverr on this system.
pub fn flaresolverr_supported() -> bool {
    flare_kind().is_some()
}

fn install_flaresolverr(l: &Layout, on: &(dyn Fn(SetupEvent) + Sync)) -> String {
    let Some(kind) = flare_kind() else {
        return "not available for this system: sites behind Cloudflare checks are left out".into();
    };
    on(SetupEvent::Begin {
        step: Step::FlareSolverr,
        text: "Getting the latest release from GitHub".into(),
    });
    let result = match kind {
        FlareKind::Program(suffix) => install_flaresolverr_program(l, suffix, on),
        FlareKind::Source(p) => install_flaresolverr_source(l, p, on),
    };
    match result {
        Ok(text) if flaresolverr_installed(l) => {
            on(SetupEvent::End {
                step: Step::FlareSolverr,
                ok: true,
                text,
            });
            match kind {
                FlareKind::Program(_) => {
                    format!("FlareSolverr program (port {FLARESOLVERR_PORT})")
                }
                FlareKind::Source(_) => format!(
                    "FlareSolverr from its source, with Chrome for Testing (port {FLARESOLVERR_PORT})"
                ),
            }
        }
        Ok(_) => "not installed: the FlareSolverr download had an unexpected layout".into(),
        Err(e) => format!("not installed: {e:#}"),
    }
}

/// Install FlareSolverr's Python source, a Python for it, and Chrome for
/// Testing. Each part is downloaded again only when a newer one is out.
fn install_flaresolverr_source(
    l: &Layout,
    p: SourcePlatform,
    on: &(dyn Fn(SetupEvent) + Sync),
) -> anyhow::Result<String> {
    let f = source_files(l, p);
    std::fs::create_dir_all(&l.flaresolverr)?;
    let begin = |text: String| {
        on(SetupEvent::Begin {
            step: Step::FlareSolverr,
            text,
        })
    };
    let mut bytes = |done, total| {
        on(SetupEvent::Bytes {
            step: Step::FlareSolverr,
            done,
            total,
        })
    };
    let mut changed = false;

    // uv installs a Python and FlareSolverr's packages in ROMFetcher's folder.
    if !f.uv.exists() {
        begin("Downloading uv, the Python installer".into());
        let url = format!(
            "https://github.com/astral-sh/uv/releases/latest/download/uv-{}.tar.gz",
            p.uv
        );
        let archive = download_to(&url, &l.flaresolverr.join("uv.tar.gz"), &mut bytes)?;
        let unpack = l.flaresolverr.join("uv-unpack");
        let _ = std::fs::remove_dir_all(&unpack);
        extract(&archive, &unpack)?;
        let uv_dir = f.uv.parent().context("uv path")?;
        let _ = std::fs::remove_dir_all(uv_dir);
        std::fs::rename(unpack.join(format!("uv-{}", p.uv)), uv_dir)
            .context("the uv download had an unexpected layout")?;
        let _ = std::fs::remove_dir_all(&unpack);
        let _ = std::fs::remove_file(&archive);
    }

    let tag = latest_tag("FlareSolverr/FlareSolverr")?;
    let version = tag.trim_start_matches('v').to_string();
    let marker = l.root.join("flaresolverr.txt");
    let marker_ok = std::fs::read_to_string(&marker).unwrap_or_default().trim() == tag;
    if !marker_ok || !f.python.exists() || !f.source.join("src").exists() {
        changed = true;
        begin(format!("Downloading FlareSolverr {version}"));
        let url =
            format!("https://github.com/FlareSolverr/FlareSolverr/archive/refs/tags/{tag}.tar.gz");
        let archive = download_to(&url, &l.flaresolverr.join("source.tar.gz"), &mut bytes)?;
        let unpack = l.flaresolverr.join("source-unpack");
        let _ = std::fs::remove_dir_all(&unpack);
        extract(&archive, &unpack)?;
        let top = std::fs::read_dir(&unpack)?
            .flatten()
            .map(|e| e.path())
            .find(|path| path.join("src").join("flaresolverr.py").exists())
            .context("the FlareSolverr download had an unexpected layout")?;
        let _ = std::fs::remove_dir_all(&f.source);
        std::fs::rename(&top, &f.source)?;
        let _ = std::fs::remove_dir_all(&unpack);
        let _ = std::fs::remove_file(&archive);

        begin("Installing Python and FlareSolverr's packages".into());
        let uv = |args: &[&std::ffi::OsStr]| -> anyhow::Result<()> {
            let out = Command::new(&f.uv)
                .args(args)
                .env("UV_PYTHON_INSTALL_DIR", &f.python_dir)
                .env("UV_CACHE_DIR", &f.cache)
                .env("UV_PYTHON_PREFERENCE", "only-managed")
                .env("UV_NO_CONFIG", "1")
                .stdin(Stdio::null())
                .output()
                .context("could not start uv")?;
            anyhow::ensure!(
                out.status.success(),
                "uv failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            Ok(())
        };
        if !f.python.exists() {
            uv(&[
                "venv".as_ref(),
                "--python".as_ref(),
                "3.13".as_ref(),
                f.venv.as_os_str(),
            ])?;
        }
        let requirements = f.source.join("requirements.txt");
        uv(&[
            "pip".as_ref(),
            "install".as_ref(),
            "--python".as_ref(),
            f.python.as_os_str(),
            "-r".as_ref(),
            requirements.as_os_str(),
        ])?;
        let _ = std::fs::remove_dir_all(&f.cache);
        std::fs::write(&marker, &tag)?;
    }
    std::fs::write(&f.launcher, LAUNCHER)?;

    let (chrome_version, chrome_url, driver_url) = chrome_for_testing(p.chrome)?;
    let chrome_marker = l.root.join("chrome.txt");
    let chrome_ok = std::fs::read_to_string(&chrome_marker)
        .unwrap_or_default()
        .trim()
        == chrome_version;
    if !chrome_ok || !f.chrome.exists() || !f.chromedriver.exists() {
        changed = true;
        begin(format!(
            "Downloading Chrome for Testing {chrome_version} (about 150 MB)"
        ));
        for (url, dir, name) in [
            (&chrome_url, &f.chrome_dir, "chrome.zip"),
            (&driver_url, &f.driver_dir, "chromedriver.zip"),
        ] {
            let archive = download_to(url, &l.flaresolverr.join(name), &mut bytes)?;
            let _ = std::fs::remove_dir_all(dir);
            unzip_with_links(&archive, dir)?;
            let _ = std::fs::remove_file(&archive);
        }
        std::fs::write(&chrome_marker, &chrome_version)?;
    }

    Ok(if changed {
        format!("Version {version} installed, with Chrome for Testing {chrome_version}")
    } else {
        format!("Version {version} is already installed")
    })
}

/// The newest stable Chrome for Testing: (version, Chrome URL, ChromeDriver URL).
fn chrome_for_testing(platform: &str) -> anyhow::Result<(String, String, String)> {
    let doc: Value = crate::http::client()
        .get("https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json")
        .send()?
        .error_for_status()?
        .json()?;
    let stable = &doc["channels"]["Stable"];
    let url = |kind: &str| {
        stable["downloads"][kind]
            .as_array()
            .and_then(|list| {
                list.iter()
                    .find(|d| d["platform"].as_str() == Some(platform))
                    .and_then(|d| d["url"].as_str())
            })
            .map(str::to_string)
            .with_context(|| format!("Chrome for Testing has no {kind} for {platform}"))
    };
    Ok((
        stable["version"]
            .as_str()
            .context("Chrome for Testing gave no version")?
            .to_string(),
        url("chrome")?,
        url("chromedriver")?,
    ))
}

/// Unpack a zip file. On macOS, `ditto` keeps the links and signatures in an
/// app bundle, which Chrome for Testing needs.
fn unzip_with_links(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        std::fs::create_dir_all(dest)?;
        let status = Command::new("/usr/bin/ditto")
            .arg("-x")
            .arg("-k")
            .arg(archive)
            .arg(dest)
            .status()
            .context("could not start ditto")?;
        anyhow::ensure!(status.success(), "could not unpack {}", archive.display());
        Ok(())
    } else {
        extract(archive, dest)
    }
}

/// Install (or update) FlareSolverr's own program.
fn install_flaresolverr_program(
    l: &Layout,
    suffix: &str,
    on: &(dyn Fn(SetupEvent) + Sync),
) -> anyhow::Result<String> {
    {
        let (asset, url) = release_asset("FlareSolverr/FlareSolverr", suffix)?;
        // The file name is the same in each release; the URL has the version.
        let version = url
            .split("/download/")
            .nth(1)
            .and_then(|v| v.split('/').next())
            .unwrap_or("")
            .trim_start_matches('v')
            .to_string();
        let marker = l.root.join("flaresolverr.txt");
        if std::fs::read_to_string(&marker).unwrap_or_default().trim() == url
            && flaresolverr_exe(l).exists()
        {
            return Ok(format!("Version {version} is already installed"));
        }
        on(SetupEvent::Begin {
            step: Step::FlareSolverr,
            text: "Downloading (about 380 MB)".into(),
        });
        let archive = download_to(&url, &l.root.join(&asset), &mut |done, total| {
            on(SetupEvent::Bytes {
                step: Step::FlareSolverr,
                done,
                total,
            })
        })?;
        on(SetupEvent::Begin {
            step: Step::FlareSolverr,
            text: "Unpacking".into(),
        });
        let _ = std::fs::remove_dir_all(&l.flaresolverr);
        extract(&archive, &l.flaresolverr)?;
        let _ = std::fs::remove_file(&archive);
        std::fs::write(&marker, &url)?;
        Ok(format!("Version {version} installed"))
    }
}

fn prowlarr_asset_suffix() -> anyhow::Result<String> {
    let os = match std::env::consts::OS {
        "windows" => "windows-core",
        "macos" => "osx-core",
        "linux" => "linux-core",
        other => anyhow::bail!("Prowlarr has no release for {other}"),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "arm" => "arm",
        other => anyhow::bail!("Prowlarr has no release for {other}"),
    };
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    Ok(format!(".{os}-{arch}.{ext}"))
}

/// The newest release asset whose name ends with `suffix`.
fn release_asset(repo: &str, suffix: &str) -> anyhow::Result<(String, String)> {
    // GitHub's API allows 60 requests an hour for each address. When it
    // refuses, read the same release from the normal release page.
    release_asset_api(repo, suffix).or_else(|api_error| {
        release_asset_page(repo, suffix)
            .with_context(|| format!("the GitHub API also failed: {api_error:#}"))
    })
}

fn release_asset_api(repo: &str, suffix: &str) -> anyhow::Result<(String, String)> {
    let release: Value = crate::http::client()
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .send()?
        .error_for_status()?
        .json()?;
    let assets = release["assets"]
        .as_array()
        .context("no assets in the release")?;
    assets
        .iter()
        .filter_map(|a| {
            Some((
                a["name"].as_str()?.to_string(),
                a["browser_download_url"].as_str()?.to_string(),
            ))
        })
        .find(|(name, _)| name.ends_with(suffix))
        .with_context(|| format!("{repo} has no release file for this system ({suffix})"))
}

/// The newest release from github.com pages: `releases/latest` moves to the
/// tag of the newest release, and `expanded_assets` lists its files.
fn release_asset_page(repo: &str, suffix: &str) -> anyhow::Result<(String, String)> {
    let client = crate::http::client();
    let tag = latest_tag(repo)?;
    let html = client
        .get(format!(
            "https://github.com/{repo}/releases/expanded_assets/{tag}"
        ))
        .send()?
        .error_for_status()?
        .text()?;
    parse_asset_links(&html, suffix)
        .with_context(|| format!("{repo} {tag} has no release file for this system ({suffix})"))
}

/// The tag of the newest release. github.com's `releases/latest` page moves
/// to the page of that tag. This has no API request limit.
fn latest_tag(repo: &str) -> anyhow::Result<String> {
    let latest = crate::http::client()
        .get(format!("https://github.com/{repo}/releases/latest"))
        .send()?
        .error_for_status()?;
    latest
        .url()
        .path()
        .rsplit_once("/tag/")
        .map(|(_, t)| t.to_string())
        .context("GitHub did not give the newest release")
}

/// The first download link in a GitHub release asset list whose file name
/// ends with `suffix`: (file name, full URL).
fn parse_asset_links(html: &str, suffix: &str) -> Option<(String, String)> {
    html.split("href=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|href| href.contains("/releases/download/"))
        .map(|href| {
            let name = href.rsplit('/').next().unwrap_or(href).to_string();
            let url = if href.starts_with('/') {
                format!("https://github.com{href}")
            } else {
                href.to_string()
            };
            (name, url)
        })
        .find(|(name, _)| name.ends_with(suffix))
}

fn download_to(
    url: &str,
    dest: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> anyhow::Result<PathBuf> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut resp = crate::http::download_client()
        .get(url)
        .send()?
        .error_for_status()?;
    let total = resp.content_length();
    let mut file = std::fs::File::create(dest)?;
    let mut buf = vec![0u8; 1 << 16];
    let mut done = 0u64;
    let mut shown = 0u64;
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut file, &buf[..n])?;
        done += n as u64;
        if done >= shown + 1_000_000 {
            shown = done;
            progress(done, total);
        }
    }
    progress(done, total);
    Ok(dest.to_path_buf())
}

fn extract(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dest)?;
    let name = archive.to_string_lossy().to_lowercase();
    if name.ends_with(".zip") {
        let file = std::fs::File::open(archive)?;
        let mut zip = zip::ZipArchive::new(file)?;
        zip.extract(dest).context("could not unpack the zip file")?;
    } else {
        let file = std::fs::File::open(archive)?;
        let gz = flate2::read::GzDecoder::new(file);
        tar::Archive::new(gz)
            .unpack(dest)
            .context("could not unpack the tar.gz file")?;
    }
    Ok(())
}

fn random_key() -> String {
    // RandomState gets its seed from the operating system's random source.
    let a = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    format!("{a:016x}{:016x}", h.finish())
}

fn read_api_key(data: &Path) -> Option<String> {
    let text = std::fs::read_to_string(data.join("config.xml")).ok()?;
    let start = text.find("<ApiKey>")? + "<ApiKey>".len();
    let end = text[start..].find("</ApiKey>")? + start;
    let key = text[start..end].trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// Make the port in config.xml equal to `PORT` (installs from before the
/// port change used 9697).
fn set_config_port(data: &Path) {
    let file = data.join("config.xml");
    let Ok(text) = std::fs::read_to_string(&file) else {
        return;
    };
    let Some(start) = text.find("<Port>").map(|i| i + "<Port>".len()) else {
        return;
    };
    let Some(end) = text[start..].find("</Port>").map(|i| i + start) else {
        return;
    };
    if text[start..end].trim() != PORT.to_string() {
        let fixed = format!("{}{PORT}{}", &text[..start], &text[end..]);
        let _ = std::fs::write(&file, fixed);
    }
}

fn write_config(data: &Path, key: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(data)?;
    let xml = format!(
        "<Config>
  <BindAddress>127.0.0.1</BindAddress>
  <Port>{PORT}</Port>
  <SslPort>16697</SslPort>
  <EnableSsl>False</EnableSsl>
  <LaunchBrowser>False</LaunchBrowser>
  <ApiKey>{key}</ApiKey>
  <AuthenticationMethod>External</AuthenticationMethod>
  <AuthenticationRequired>DisabledForLocalAddresses</AuthenticationRequired>
  <Branch>master</Branch>
  <LogLevel>info</LogLevel>
  <UrlBase></UrlBase>
  <InstanceName>ROMFetcher Prowlarr</InstanceName>
  <UpdateMechanism>BuiltIn</UpdateMechanism>
  <AnalyticsEnabled>False</AnalyticsEnabled>
</Config>
"
    );
    std::fs::write(data.join("config.xml"), xml)?;
    Ok(())
}

/// True for the Prowlarr definitions that ROMFetcher adds: public torrent
/// sites in English with both console and PC games. These are the filters
/// "torrent, en-US, Public, Console, PC" in Prowlarr's "Add indexer" list.
pub fn wanted_definition(def: &Value) -> bool {
    let categories: Vec<i64> = def["capabilities"]["categories"]
        .as_array()
        .map(|a| a.iter().filter_map(|c| c["id"].as_i64()).collect())
        .unwrap_or_default();
    def["protocol"] == "torrent"
        && def["privacy"] == "public"
        && def["language"] == "en-US"
        && categories.contains(&CONSOLE)
        && categories.contains(&PC)
}

/// Newznab category ids.
const CONSOLE: i64 = 1000;
const PC: i64 = 4000;

/// The result of a site check.
#[derive(Debug, Default, Serialize)]
pub struct SitesReport {
    /// Sites that were added now.
    pub added: Vec<String>,
    /// Sites that are on and answer.
    pub working: Vec<String>,
    /// Sites that are not added or are off, with the reason.
    pub failed: Vec<String>,
}

impl SitesReport {
    pub fn on(&self) -> usize {
        self.added.len() + self.working.len()
    }

    pub fn summary(&self) -> String {
        let total = self.on() + self.failed.len();
        format!("{} of {total} sites are on", self.on())
    }
}

/// What one site check found.
enum Outcome {
    Added(String),
    Working(String),
    Failed(String),
}

/// Add the FlareSolverr proxy and every wanted site that is missing. Then
/// test each torrent site: turn off the sites that do not answer, and turn
/// on again the sites that answer. A site that moved gets a mirror address
/// that answers.
fn configure(
    client: &Prowlarr,
    flaresolverr: bool,
    on: &(dyn Fn(SetupEvent) + Sync),
) -> anyhow::Result<SitesReport> {
    let http = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()?;
    let api = |path: &str| format!("{}/api/v1/{path}", client.base());
    let get = |path: &str| -> anyhow::Result<Value> {
        Ok(http
            .get(api(path))
            .header("X-Api-Key", client.key())
            .send()?
            .error_for_status()?
            .json()?)
    };
    // POST or PUT a body. An error gets Prowlarr's own reason.
    let send = |method: reqwest::Method, path: &str, body: &Value| -> anyhow::Result<Value> {
        let resp = http
            .request(method, api(path))
            .header("X-Api-Key", client.key())
            .json(body)
            .send()?;
        let status = resp.status();
        let text = resp.text()?;
        if !status.is_success() {
            let reason: String = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.as_array()
                        .and_then(|a| a.first())
                        .and_then(|e| e["errorMessage"].as_str().map(str::to_string))
                })
                .unwrap_or_else(|| {
                    format!("{status}: {}", text.chars().take(200).collect::<String>())
                });
            anyhow::bail!("{reason}");
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    };
    let post = |path: &str, body: &Value| send(reqwest::Method::POST, path, body);

    // Link FlareSolverr to Prowlarr. When that fails, the setup continues
    // without it: only the sites behind Cloudflare checks then fail.
    let link_flaresolverr = || -> anyhow::Result<i64> {
        let existing = get("tag")?;
        let tag = existing
            .as_array()
            .and_then(|a| a.iter().find(|t| t["label"] == "flaresolverr"))
            .and_then(|t| t["id"].as_i64());
        let tag = match tag {
            Some(t) => t,
            None => post("tag", &json!({ "label": "flaresolverr" }))?["id"]
                .as_i64()
                .context("Prowlarr did not make the tag")?,
        };
        let proxies = get("indexerProxy")?;
        let has = proxies
            .as_array()
            .is_some_and(|a| a.iter().any(|p| p["implementation"] == "FlareSolverr"));
        if !has {
            let schema = get("indexerProxy/schema")?;
            let mut proxy = schema
                .as_array()
                .and_then(|a| a.iter().find(|p| p["implementation"] == "FlareSolverr"))
                .cloned()
                .context("this Prowlarr has no FlareSolverr proxy type")?;
            proxy["name"] = json!("FlareSolverr");
            proxy["tags"] = json!([tag]);
            if let Some(fields) = proxy["fields"].as_array_mut() {
                for f in fields {
                    match f["name"].as_str() {
                        Some("host") => {
                            f["value"] = json!(format!("http://127.0.0.1:{FLARESOLVERR_PORT}/"))
                        }
                        Some("requestTimeout") => f["value"] = json!(60),
                        _ => {}
                    }
                }
            }
            post("indexerProxy?forceSave=true", &proxy)?;
        }
        Ok(tag)
    };
    let flare_tag: Option<i64> = if flaresolverr {
        match link_flaresolverr() {
            Ok(tag) => Some(tag),
            Err(e) => {
                on(SetupEvent::Begin {
                    step: Step::Sites,
                    text: format!(
                        "FlareSolverr does not work ({}). Sites behind Cloudflare checks will fail",
                        short_reason(&format!("{e:#}"))
                    ),
                });
                None
            }
        }
    } else {
        None
    };

    let existing = get("indexer")?;
    let existing: Vec<Value> = existing
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|i| i["protocol"] == "torrent")
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let schema = get("indexer/schema")?;
    let schema = schema.as_array().cloned().unwrap_or_default();
    let definition = |v: &Value| v["definitionName"].as_str().unwrap_or("").to_lowercase();

    // The work: each torrent site that is in Prowlarr, then each wanted
    // site that is not.
    let mut work: Vec<(Value, Option<Value>)> = existing
        .iter()
        .map(|i| {
            let def = schema
                .iter()
                .find(|s| definition(s) == definition(i))
                .cloned();
            (i.clone(), def)
        })
        .collect();
    for def in schema.iter().filter(|d| wanted_definition(d)) {
        if !existing.iter().any(|i| definition(i) == definition(def)) {
            work.push((Value::Null, Some(def.clone())));
        }
    }

    let site = |name: &str, state| {
        on(SetupEvent::Site {
            name: name.to_string(),
            state,
        })
    };

    // Each site test can take a minute (more through FlareSolverr), so the
    // sites are tested at the same time.
    let results: Vec<Outcome> = std::thread::scope(|scope| {
        let workers: Vec<_> = work
            .into_iter()
            .map(|(present, def)| {
                let (send, site) = (&send, &site);
                scope.spawn(move || check_site(present, def, flare_tag, send, site))
            })
            .collect();
        workers.into_iter().filter_map(|w| w.join().ok()).collect()
    });
    let mut report = SitesReport::default();
    for r in results {
        match r {
            Outcome::Added(n) => report.added.push(n),
            Outcome::Working(n) => report.working.push(n),
            Outcome::Failed(e) => report.failed.push(e),
        }
    }
    Ok(report)
}

/// Add one site, or test one site that Prowlarr has. `present` is the
/// site in Prowlarr (null when it is not added), `def` its definition.
fn check_site(
    present: Value,
    def: Option<Value>,
    flare_tag: Option<i64>,
    send: &dyn Fn(reqwest::Method, &str, &Value) -> anyhow::Result<Value>,
    site: &dyn Fn(&str, SiteState),
) -> Outcome {
    let adding = present.is_null();
    let mut body = if adding {
        let Some(mut d) = def.clone() else {
            return Outcome::Failed("a site with no definition".into());
        };
        d["appProfileId"] = json!(1);
        d["priority"] = json!(25);
        d["tags"] = json!(flare_tag.into_iter().collect::<Vec<_>>());
        d
    } else {
        present.clone()
    };
    let name = body["name"].as_str().unwrap_or("site").to_string();
    let was_on = !adding && present["enable"].as_bool().unwrap_or(false);
    if let Some(tag) = flare_tag
        && let Some(tags) = body["tags"].as_array_mut()
        && !tags.iter().any(|t| t.as_i64() == Some(tag))
    {
        tags.push(json!(tag));
    }

    // Sites move between mirror addresses: try the current address first,
    // then each other address that Prowlarr lists, until one answers.
    let base_field = body["fields"]
        .as_array()
        .and_then(|fields| fields.iter().position(|f| f["name"] == "baseUrl"));
    let current = base_field
        .and_then(|i| body["fields"][i]["value"].as_str())
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let mut mirrors: Vec<String> = current.iter().cloned().collect();
    let listed = def
        .as_ref()
        .and_then(|d| d["indexerUrls"].as_array())
        .or_else(|| body["indexerUrls"].as_array())
        .cloned()
        .unwrap_or_default();
    for m in listed.iter().filter_map(Value::as_str) {
        if !mirrors
            .iter()
            .any(|x| x.trim_end_matches('/') == m.trim_end_matches('/'))
        {
            mirrors.push(m.to_string());
        }
    }
    let mirrors: Vec<Option<String>> = if base_field.is_none() || mirrors.is_empty() {
        vec![None]
    } else {
        mirrors.into_iter().map(Some).collect()
    };

    let started = Instant::now();
    let mut last = String::new();
    let of = mirrors.len();
    for (n, mirror) in mirrors.iter().enumerate() {
        if n > 0 && started.elapsed() > SITE_LIMIT {
            break;
        }
        if let (Some(i), Some(m)) = (base_field, mirror) {
            body["fields"][i]["value"] = json!(m);
        }
        site(
            &name,
            SiteState::Checking {
                address: mirror
                    .as_deref()
                    .map(|m| m.trim_end_matches('/').to_string())
                    .unwrap_or_default(),
                attempt: n + 1,
                of,
            },
        );
        body["enable"] = json!(true);
        // Prowlarr tests an enabled site before it saves it.
        let result = if adding {
            send(reqwest::Method::POST, "indexer?forceSave=true", &body)
        } else {
            let id = body["id"].as_i64().unwrap_or_default();
            send(
                reqwest::Method::PUT,
                &format!("indexer/{id}?forceSave=true"),
                &body,
            )
        };
        match result {
            Ok(_) => {
                site(
                    &name,
                    if adding {
                        SiteState::Added
                    } else if was_on {
                        SiteState::Working
                    } else {
                        SiteState::TurnedOn
                    },
                );
                return if adding {
                    Outcome::Added(name)
                } else {
                    Outcome::Working(name)
                };
            }
            Err(e) => last = format!("{e:#}"),
        }
    }
    let reason = short_reason(&last);
    if !adding {
        // Turn the site off, with its first address, so that searches do
        // not wait for it. The next check tests it again.
        let mut off = present.clone();
        off["enable"] = json!(false);
        let id = off["id"].as_i64().unwrap_or_default();
        let _ = send(
            reqwest::Method::PUT,
            &format!("indexer/{id}?forceSave=true"),
            &off,
        );
    }
    site(
        &name,
        if adding {
            SiteState::Failed {
                reason: reason.clone(),
            }
        } else {
            SiteState::TurnedOff {
                reason: reason.clone(),
            }
        },
    );
    Outcome::Failed(format!("{name}: {reason}"))
}

/// A short reason for a failed site test. Prowlarr's own text is long and
/// points to its wiki.
fn short_reason(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.contains("unable to connect") || lower.contains("dns") {
        "No address answered. Your internet provider can block this site; a VPN can help.".into()
    } else if lower.contains("cloudflare") {
        "The site has a Cloudflare check that FlareSolverr did not pass.".into()
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "The site did not answer in time.".into()
    } else {
        let first = text.split(". ").next().unwrap_or(text);
        first.chars().take(160).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(protocol: &str, privacy: &str, language: &str, cats: &[i64]) -> Value {
        json!({
            "protocol": protocol,
            "privacy": privacy,
            "language": language,
            "capabilities": {
                "categories": cats.iter().map(|c| json!({ "id": c })).collect::<Vec<_>>()
            }
        })
    }

    #[test]
    fn reads_the_nssutil_version() {
        let bytes = b"\0NSSUTIL_3.12\0NSSUTIL_3.108\0NSSUTIL_3.94\0NSSUTIL_3.x\0";
        assert_eq!(nssutil_version(bytes), Some(108));
        assert_eq!(nssutil_version(b"nothing"), None);
    }

    #[test]
    fn reads_release_links_from_the_release_page() {
        let html = r#"<a href="/P/P/releases/download/v2/P.master.2.linux-musl-core-x64.tar.gz">
            <a href="/P/P/releases/download/v2/P.master.2.linux-core-x64.tar.gz">"#;
        let (name, url) = parse_asset_links(html, ".linux-core-x64.tar.gz").unwrap();
        assert_eq!(name, "P.master.2.linux-core-x64.tar.gz");
        assert_eq!(
            url,
            "https://github.com/P/P/releases/download/v2/P.master.2.linux-core-x64.tar.gz"
        );
        assert!(parse_asset_links(html, ".windows-core-x64.zip").is_none());
    }

    #[test]
    fn wants_public_english_sites_with_console_and_pc_games() {
        assert!(wanted_definition(&def(
            "torrent",
            "public",
            "en-US",
            &[1000, 2000, 4000]
        )));
        // Console only, PC only, private, other language, usenet.
        assert!(!wanted_definition(&def(
            "torrent",
            "public",
            "en-US",
            &[1000]
        )));
        assert!(!wanted_definition(&def(
            "torrent",
            "public",
            "en-US",
            &[4000]
        )));
        assert!(!wanted_definition(&def(
            "torrent",
            "private",
            "en-US",
            &[1000, 4000]
        )));
        assert!(!wanted_definition(&def(
            "torrent",
            "public",
            "ru-RU",
            &[1000, 4000]
        )));
        assert!(!wanted_definition(&def(
            "usenet",
            "public",
            "en-US",
            &[1000, 4000]
        )));
    }
}
