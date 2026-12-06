//! A Prowlarr (and FlareSolverr) that ROMFetcher installs and runs itself,
//! for users who do not have their own Prowlarr server.
//!
//! Prowlarr comes from its GitHub releases and listens on 127.0.0.1 only.
//! FlareSolverr gets past Cloudflare checks on some indexers. ROMFetcher
//! runs the FlareSolverr program from its GitHub releases (Windows and Linux
//! x64 only). Everything stays in ROMFetcher's own data folder.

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

pub const PORT: u16 = 9697;
pub const FLARESOLVERR_PORT: u16 = 8192;

/// Public indexers with console and PC game torrents, by Prowlarr
/// definition name.
pub const INDEXERS: &[&str] = &["knaben", "thepiratebay", "limetorrents", "nyaasi", "1337x"];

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
/// and save the connection in the settings.
pub fn install(
    paths: &AppPaths,
    settings: &mut Settings,
    with_flaresolverr: bool,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<SetupReport> {
    let l = layout(paths);
    std::fs::create_dir_all(&l.data)?;
    stop(paths);

    say("Getting the latest Prowlarr release from GitHub");
    let (asset, url) = release_asset("Prowlarr/Prowlarr", &prowlarr_asset_suffix()?)?;
    let marker = l.root.join("installed.txt");
    let installed = std::fs::read_to_string(&marker).unwrap_or_default();
    if installed.trim() == asset && prowlarr_exe(&l).exists() {
        say(&format!("{asset} is already installed"));
    } else {
        say(&format!("Downloading {asset}"));
        let archive = download_to(&url, &l.root.join(&asset), say)?;
        let _ = std::fs::remove_dir_all(&l.bin);
        extract(&archive, &l.bin)?;
        let _ = std::fs::remove_file(&archive);
        std::fs::write(&marker, &asset)?;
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

    let flaresolverr = if with_flaresolverr {
        install_flaresolverr(&l, say)
    } else {
        "not installed (setup without FlareSolverr)".to_string()
    };

    say("Starting Prowlarr");
    start(&l, settings)?;
    let client = Prowlarr::new(&settings.prowlarr).context("Prowlarr settings are not complete")?;
    let version = wait_ready(&client, Duration::from_secs(120))?;

    let flare_ok = !flaresolverr.starts_with("not");
    if flare_ok {
        say("Waiting for FlareSolverr to start its browser");
        wait_flaresolverr(Duration::from_secs(120))?;
    }
    say("Adding indexers");
    let (added, failed) = configure(&client, flare_ok)?;
    Ok(SetupReport {
        url: settings.prowlarr.url.clone(),
        version,
        flaresolverr,
        indexers_added: added,
        indexers_failed: failed,
    })
}

/// Start the managed Prowlarr (and FlareSolverr) when it does not answer.
pub fn ensure_running(paths: &AppPaths, settings: &Settings) -> anyhow::Result<()> {
    if !settings.prowlarr.managed {
        return Ok(());
    }
    let client = Prowlarr::new(&settings.prowlarr).context("Prowlarr is not set up")?;
    if client.status().is_ok() {
        return Ok(());
    }
    let l = layout(paths);
    start(&l, settings)?;
    wait_ready(&client, Duration::from_secs(60)).map(|_| ())
}

/// Stop the managed processes.
pub fn stop(paths: &AppPaths) {
    let l = layout(paths);
    for name in ["prowlarr.pid", "flaresolverr.pid"] {
        let file = l.root.join(name);
        if let Ok(pid) = std::fs::read_to_string(&file) {
            let pid = pid.trim();
            if !pid.is_empty() {
                #[cfg(windows)]
                let _ = Command::new("taskkill")
                    .args(["/PID", pid, "/T", "/F"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                #[cfg(not(windows))]
                let _ = Command::new("kill").arg(pid).status();
            }
            let _ = std::fs::remove_file(file);
        }
    }
}

fn start(l: &Layout, settings: &Settings) -> anyhow::Result<()> {
    let _ = settings;
    let fs_exe = flaresolverr_exe(l);
    if fs_exe.exists() {
        let mut cmd = Command::new(&fs_exe);
        cmd.env("PORT", FLARESOLVERR_PORT.to_string())
            .env("HOST", "127.0.0.1")
            .env("HEADLESS", "true");
        if let Ok(child) = spawn_detached(cmd, &l.root.join("flaresolverr.log")) {
            let _ = std::fs::write(l.root.join("flaresolverr.pid"), child.to_string());
        }
    }
    let exe = prowlarr_exe(l);
    if !exe.exists() {
        anyhow::bail!("Prowlarr is not installed; run `romfetcher-cli prowlarr setup`");
    }
    let mut cmd = Command::new(&exe);
    cmd.arg("-nobrowser")
        .arg(format!("-data={}", native(&l.data)));
    let pid = spawn_detached(cmd, &l.root.join("prowlarr.log"))?;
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

fn install_flaresolverr(l: &Layout, say: &mut dyn FnMut(&str)) -> String {
    let suffix = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "windows_x64.zip",
        ("linux", "x86_64") => "linux_x64.tar.gz",
        _ => {
            return "not installed: FlareSolverr has no program for this system, so indexers behind Cloudflare checks are left out".into();
        }
    };
    let result = (|| -> anyhow::Result<()> {
        let (asset, url) = release_asset("FlareSolverr/FlareSolverr", suffix)?;
        // The file name is the same in each release; the URL has the version.
        let marker = l.root.join("flaresolverr.txt");
        if std::fs::read_to_string(&marker).unwrap_or_default().trim() == url
            && flaresolverr_exe(l).exists()
        {
            say("FlareSolverr is already installed");
            return Ok(());
        }
        say("Getting FlareSolverr from GitHub (about 380 MB)");
        let archive = download_to(&url, &l.root.join(&asset), say)?;
        let _ = std::fs::remove_dir_all(&l.flaresolverr);
        extract(&archive, &l.flaresolverr)?;
        let _ = std::fs::remove_file(&archive);
        std::fs::write(&marker, &url)?;
        Ok(())
    })();
    match result {
        Ok(()) if flaresolverr_exe(l).exists() => {
            format!("FlareSolverr program (port {FLARESOLVERR_PORT})")
        }
        Ok(()) => "not installed: the FlareSolverr download had an unexpected layout".into(),
        Err(e) => format!("not installed: {e:#}"),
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

fn download_to(url: &str, dest: &Path, say: &mut dyn FnMut(&str)) -> anyhow::Result<PathBuf> {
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
        if done >= shown + 25_000_000 {
            shown = done;
            say(&format!(
                "  {} / {} MB",
                done / 1_000_000,
                total
                    .map(|t| (t / 1_000_000).to_string())
                    .unwrap_or("?".into())
            ));
        }
    }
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

fn write_config(data: &Path, key: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(data)?;
    let xml = format!(
        "<Config>
  <BindAddress>127.0.0.1</BindAddress>
  <Port>{PORT}</Port>
  <SslPort>6697</SslPort>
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

/// Add the FlareSolverr proxy and the public indexers that are missing.
fn configure(client: &Prowlarr, flaresolverr: bool) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let http = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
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
    let post = |path: &str, body: &Value| -> anyhow::Result<Value> {
        let resp = http
            .post(api(path))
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
                .unwrap_or_else(|| text.chars().take(200).collect());
            anyhow::bail!("{status}: {reason}");
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    };

    let mut tags: Vec<i64> = Vec::new();
    if flaresolverr {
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
        tags.push(tag);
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
    }

    let existing = get("indexer")?;
    let have: Vec<String> = existing
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| i["definitionName"].as_str().map(str::to_lowercase))
                .collect()
        })
        .unwrap_or_default();
    let schema = get("indexer/schema")?;
    let schema = schema.as_array().cloned().unwrap_or_default();
    let mut added = Vec::new();
    let mut failed = Vec::new();
    for want in INDEXERS {
        if have.iter().any(|h| h == want) {
            continue;
        }
        let Some(mut def) = schema
            .iter()
            .find(|s| {
                s["definitionName"]
                    .as_str()
                    .is_some_and(|d| d.eq_ignore_ascii_case(want))
            })
            .cloned()
        else {
            failed.push(format!("{want}: not in this Prowlarr version"));
            continue;
        };
        let name = def["name"].as_str().unwrap_or(want).to_string();
        def["enable"] = json!(true);
        def["appProfileId"] = json!(1);
        def["priority"] = json!(25);
        def["tags"] = json!(tags);
        // Sites move between mirror addresses: try each one that Prowlarr
        // lists until one answers.
        let base_field = def["fields"]
            .as_array()
            .and_then(|fields| fields.iter().position(|f| f["name"] == "baseUrl"));
        let mirrors: Vec<Value> = def["indexerUrls"].as_array().cloned().unwrap_or_default();
        let mut result = post("indexer?forceSave=true", &def);
        if result.is_err()
            && let Some(i) = base_field
        {
            for mirror in mirrors.into_iter().skip(1) {
                def["fields"][i]["value"] = mirror;
                result = post("indexer?forceSave=true", &def);
                if result.is_ok() {
                    break;
                }
            }
        }
        match result {
            Ok(_) => added.push(name),
            Err(e) => failed.push(format!("{name}: {e:#}")),
        }
    }
    Ok((added, failed))
}
