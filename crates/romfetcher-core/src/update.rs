//! Silent self-update from the latest GitHub release.
//!
//! The app checks the latest release of apotenza92/rom-fetcher. When the
//! release is newer than the running copy and has this platform's package
//! and `SHA256SUMS.txt`, the app downloads the package and checks its
//! SHA-256. On macOS, the new app must also have ROMFetcher's Developer ID
//! signature and pass Gatekeeper.
//!
//! The update has two steps. [`prepare`] does all the work that can occur
//! while the app runs: download, check and unpack. [`Prepared::hand_over`]
//! then starts a small script that waits until the app has stopped, puts the
//! new version in place of the old one (and puts the old one back if this
//! fails), and can start the app again.
//!
//! Set ROMFETCHER_NO_UPDATE=1 to stop updates. Builds that run from a Cargo
//! `target` folder never update.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

/// This page redirects to the tag of the latest release. It is not the
/// GitHub API, so it has no limit of 60 requests an hour.
pub const LATEST_URL: &str = "https://github.com/apotenza92/rom-fetcher/releases/latest";
/// All update files come from below this address.
pub const DOWNLOAD_PREFIX: &str = "https://github.com/apotenza92/rom-fetcher/releases/download/";
pub const CHECKSUMS_NAME: &str = "SHA256SUMS.txt";
/// The command-line flag that a restart after an update gives the app, so
/// that it opens behind the other windows.
pub const BACKGROUND_FLAG: &str = "--background";
const BUNDLE_ID: &str = "com.apotenza.romfetcher";
const APPLE_TEAM_ID: &str = "27JL2VERNC";
const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CHECKSUMS_BYTES: u64 = 64 * 1024;

/// A `major.minor.patch` version, written with or without a `v`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    pub fn parse(value: &str) -> Option<Version> {
        let value = value.trim();
        let value = value.strip_prefix('v').unwrap_or(value);
        let mut parts = value.split('.');
        let mut next = || parts.next()?.parse::<u64>().ok();
        let version = Version(next()?, next()?, next()?);
        parts.next().is_none().then_some(version)
    }

    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is major.minor.patch")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Where the running copy is, as each package puts it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Install {
    /// `…/ROMFetcher.app`.
    MacBundle(PathBuf),
    /// The folder of romfetcher.exe, from the Windows zip.
    WindowsFolder(PathBuf),
    /// The AppImage file.
    LinuxAppImage(PathBuf),
    /// ~/.local/bin, where the install.sh of the Linux package puts the programs.
    LinuxUser(PathBuf),
    /// The unpacked folder of the Linux package.
    LinuxFolder(PathBuf),
}

/// The install of the running copy, or `None` when it must not update.
pub fn current_install() -> Option<Install> {
    if std::env::var_os("ROMFETCHER_NO_UPDATE").is_some_and(|v| !v.is_empty() && v != "0") {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let exe = plain_path(fs::canonicalize(&exe).unwrap_or(exe));
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let home = dirs::home_dir();
    install_for(&exe, appimage.as_deref(), home.as_deref())
}

/// On Windows, `canonicalize` gives `\\?\C:\...`. PowerShell does not
/// accept this form in Test-Path and Start-Process, so remove the prefix.
fn plain_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => path,
    }
}

fn install_for(exe: &Path, appimage: Option<&Path>, home: Option<&Path>) -> Option<Install> {
    if let Some(appimage) = appimage.filter(|_| cfg!(target_os = "linux")) {
        return Some(Install::LinuxAppImage(appimage.to_path_buf()));
    }
    // A development build.
    if exe
        .ancestors()
        .any(|a| a.file_name().is_some_and(|n| n == "target"))
    {
        return None;
    }
    let dir = exe.parent()?;
    if cfg!(target_os = "macos") {
        let contents = dir.parent()?;
        let bundle = contents.parent()?;
        let ok = dir.file_name()? == "MacOS"
            && contents.file_name()? == "Contents"
            && bundle.extension().is_some_and(|e| e == "app")
            // macOS runs an app that was not moved out of Downloads from a
            // read-only copy.
            && !bundle.to_string_lossy().contains("/AppTranslocation/");
        return ok.then(|| Install::MacBundle(bundle.to_path_buf()));
    }
    if cfg!(target_os = "windows") {
        return Some(Install::WindowsFolder(dir.to_path_buf()));
    }
    if cfg!(target_os = "linux") {
        if home.is_some_and(|h| dir == h.join(".local").join("bin")) {
            return Some(Install::LinuxUser(dir.to_path_buf()));
        }
        return Some(Install::LinuxFolder(dir.to_path_buf()));
    }
    None
}

/// The release file for this platform and install.
pub fn package_name(version: Version, install: &Install) -> Option<String> {
    let platform = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x64.zip"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64.zip"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "macos-x64.zip"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        match install {
            Install::LinuxAppImage(_) => "linux-x64.AppImage",
            _ => "linux-x64.tar.gz",
        }
    } else {
        return None;
    };
    Some(format!("ROMFetcher-{version}-{platform}"))
}

/// `sha256sum` output: a 64-digit hash, spaces, then the name (with a `*`
/// before it in binary mode).
pub fn parse_checksums(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        let valid = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        (valid && file == name).then(|| hash.to_ascii_lowercase())
    })
}

fn client(redirects: bool) -> Result<reqwest::blocking::Client> {
    let policy = if redirects {
        reqwest::redirect::Policy::limited(5)
    } else {
        reqwest::redirect::Policy::none()
    };
    Ok(reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(policy)
        .user_agent(concat!("ROMFetcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30 * 60))
        .build()?)
}

/// The version of the latest release.
pub fn latest_version() -> Result<Version> {
    let response = client(false)?.get(LATEST_URL).send()?;
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .ok_or_else(|| anyhow!("GitHub gave no latest release (HTTP {})", response.status()))?;
    let tag = location
        .rsplit_once("/releases/tag/")
        .map(|(_, tag)| tag)
        .ok_or_else(|| anyhow!("unexpected latest release address {location}"))?;
    Version::parse(tag).ok_or_else(|| anyhow!("the latest release tag {tag} is not a version"))
}

fn get_bounded(client: &reqwest::blocking::Client, url: &str, limit: u64) -> Result<Vec<u8>> {
    let response = client.get(url).send()?;
    if !response.status().is_success() {
        bail!("HTTP {} for {url}", response.status().as_u16());
    }
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bail!("{url} is larger than expected");
    }
    Ok(bytes)
}

/// Download `name` of release `version` to `path`, and check it against the
/// release's SHA256SUMS.txt.
fn download(version: Version, name: &str, path: &Path) -> Result<()> {
    let client = client(true)?;
    let base = format!("{DOWNLOAD_PREFIX}v{version}/");
    let sums = get_bounded(
        &client,
        &format!("{base}{CHECKSUMS_NAME}"),
        MAX_CHECKSUMS_BYTES,
    )?;
    let expected = parse_checksums(&String::from_utf8_lossy(&sums), name)
        .ok_or_else(|| anyhow!("{CHECKSUMS_NAME} does not list {name}"))?;
    let response = client.get(format!("{base}{name}")).send()?;
    if !response.status().is_success() {
        bail!("HTTP {} for {name}", response.status().as_u16());
    }
    let result = write_verified(response, path, &expected);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn write_verified(mut source: impl Read, path: &Path, expected: &str) -> Result<()> {
    let mut file = File::create(path)?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_PACKAGE_BYTES {
            bail!("the update is larger than expected");
        }
        hasher.update(&buffer[..n]);
        file.write_all(&buffer[..n])?;
    }
    file.sync_all()?;
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        bail!("the update does not match {CHECKSUMS_NAME}");
    }
    Ok(())
}

/// An update that is ready. It waits for the app to stop.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub version: Version,
    work: PathBuf,
    step: Step,
}

#[derive(Clone, Debug)]
enum Step {
    /// Another copy (for example, of a different user) has already installed
    /// a newer version: only start the app again.
    RestartOnly {
        launch: PathBuf,
    },
    Mac {
        staged: PathBuf,
        bundle: PathBuf,
    },
    Windows {
        new: PathBuf,
        dir: PathBuf,
    },
    AppImage {
        staged: PathBuf,
        file: PathBuf,
    },
    LinuxUser {
        package: PathBuf,
        launch: PathBuf,
    },
    LinuxFolder {
        package: PathBuf,
        dir: PathBuf,
    },
}

/// The version of the copy that is now on disk, when it can be read.
pub fn version_on_disk(install: &Install) -> Option<Version> {
    match install {
        Install::MacBundle(bundle) => {
            let plist = fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
            let after = plist
                .split("<key>CFBundleShortVersionString</key>")
                .nth(1)?;
            let value = after.split("<string>").nth(1)?.split("</string>").next()?;
            Version::parse(value)
        }
        _ => None,
    }
}

/// The program that starts the app of `install`.
fn launcher(install: &Install) -> PathBuf {
    match install {
        Install::MacBundle(bundle) => bundle.clone(),
        Install::WindowsFolder(dir) => dir.join("romfetcher.exe"),
        Install::LinuxAppImage(file) => file.clone(),
        Install::LinuxUser(dir) | Install::LinuxFolder(dir) => dir.join("romfetcher"),
    }
}

/// Check for a newer release. If there is one, download, check and unpack
/// it in `data_dir/update`, and return the update.
pub fn prepare(install: &Install, data_dir: &Path) -> Result<Option<Prepared>> {
    let current = Version::current();
    let root = data_dir.join("update");
    if let Some(on_disk) = version_on_disk(install).filter(|v| *v > current) {
        return Ok(Some(Prepared {
            version: on_disk,
            work: root.join(format!("restart-{on_disk}")),
            step: Step::RestartOnly {
                launch: launcher(install),
            },
        }));
    }
    let latest = latest_version()?;
    if latest <= current {
        return Ok(None);
    }
    let name = package_name(latest, install).context("no update package for this platform")?;
    let work = root.join(latest.to_string());
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let package = work.join(&name);
    download(latest, &name, &package)?;
    let step = match install {
        Install::MacBundle(bundle) => prepare_mac(&package, &work, bundle, latest)?,
        Install::WindowsFolder(dir) => {
            let new = work.join("package");
            unzip(&package, &new)?;
            let new = new.join("ROMFetcher");
            if !new.join("romfetcher.exe").is_file() {
                bail!("the update package has no romfetcher.exe");
            }
            let _ = fs::remove_file(&package);
            Step::Windows {
                new,
                dir: dir.clone(),
            }
        }
        Install::LinuxAppImage(file) => {
            // Put the new file next to the old one, so that the swap is a
            // rename on the same file system.
            let staged = file.with_file_name(format!(".ROMFetcher-{latest}.AppImage.update"));
            fs::copy(&package, &staged)
                .with_context(|| format!("could not write next to {}", file.display()))?;
            set_executable(&staged)?;
            let _ = fs::remove_file(&package);
            Step::AppImage {
                staged,
                file: file.clone(),
            }
        }
        Install::LinuxUser(dir) | Install::LinuxFolder(dir) => {
            let unpacked = work.join("package");
            untar(&package, &unpacked)?;
            let folder = unpacked.join(format!("ROMFetcher-{latest}-linux-x64"));
            if !folder.join("romfetcher").is_file() {
                bail!("the update package has no romfetcher program");
            }
            let _ = fs::remove_file(&package);
            if matches!(install, Install::LinuxUser(_)) {
                Step::LinuxUser {
                    package: folder,
                    launch: dir.join("romfetcher"),
                }
            } else {
                Step::LinuxFolder {
                    package: folder,
                    dir: dir.clone(),
                }
            }
        }
    };
    Ok(Some(Prepared {
        version: latest,
        work,
        step,
    }))
}

fn run(command: &mut Command, what: &str) -> Result<()> {
    hide_console(command);
    let output = command
        .output()
        .with_context(|| format!("could not run {what}"))?;
    if !output.status.success() {
        bail!(
            "{what} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn prepare_mac(package: &Path, work: &Path, bundle: &Path, version: Version) -> Result<Step> {
    let extracted = work.join("extracted");
    fs::create_dir_all(&extracted)?;
    run(
        Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(package)
            .arg(&extracted),
        "ditto",
    )?;
    let app = extracted.join("ROMFetcher.app");
    let requirement = format!(
        "=identifier \"{BUNDLE_ID}\" and anchor apple generic and certificate leaf[subject.OU] = \"{APPLE_TEAM_ID}\""
    );
    run(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict", "-R"])
            .arg(&requirement)
            .arg(&app),
        "the signature check",
    )?;
    run(
        Command::new("/usr/sbin/spctl")
            .args(["--assess", "--type", "execute"])
            .arg(&app),
        "the Gatekeeper check",
    )?;
    if version_on_disk(&Install::MacBundle(app.clone())) != Some(version) {
        bail!("the downloaded app is not version {version}");
    }
    let parent = bundle.parent().context("the app has no folder")?;
    let staged = parent.join(format!(".ROMFetcher {version} update.app"));
    let _ = fs::remove_dir_all(&staged);
    run(
        Command::new("/usr/bin/ditto").arg(&app).arg(&staged),
        "the copy of the new app",
    )?;
    let _ = fs::remove_dir_all(&extracted);
    let _ = fs::remove_file(package);
    Ok(Step::Mac {
        staged,
        bundle: bundle.to_path_buf(),
    })
}

fn unzip(package: &Path, to: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(File::open(package)?)?;
    archive.extract(to)?;
    Ok(())
}

fn untar(package: &Path, to: &Path) -> Result<()> {
    let gz = flate2::read::GzDecoder::new(File::open(package)?);
    let mut archive = tar::Archive::new(gz);
    archive.set_preserve_permissions(true);
    archive.unpack(to)?;
    Ok(())
}

#[cfg(unix)]
fn set_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn set_executable(_: &Path) -> io::Result<()> {
    Ok(())
}

fn sh(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn ps(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

impl Prepared {
    /// The script that completes the update after process `pid` stops.
    pub fn script(&self, pid: u32, restart: bool) -> String {
        let work = sh(&self.work);
        let restart = u8::from(restart);
        let wait = format!("pid={pid}\nwhile kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done\n");
        let start_linux = |launch: &Path| {
            format!(
                "if [ {restart} = 1 ]; then setsid {} {BACKGROUND_FLAG} >/dev/null 2>&1 </dev/null & fi\n",
                sh(launch)
            )
        };
        match &self.step {
            Step::RestartOnly { launch } => {
                if cfg!(target_os = "windows") {
                    format!(
                        "$processId = {pid}\nwhile (Get-Process -Id $processId -ErrorAction SilentlyContinue) {{ Start-Sleep -Milliseconds 200 }}\n\
                         if (${}) {{ Start-Process -FilePath {} -ArgumentList '{BACKGROUND_FLAG}' }}\n",
                        if restart == 1 { "true" } else { "false" },
                        ps(launch)
                    )
                } else if cfg!(target_os = "macos") {
                    format!(
                        "#!/bin/sh\n{wait}if [ {restart} = 1 ]; then /usr/bin/open -g {} --args {BACKGROUND_FLAG}; fi\n",
                        sh(launch)
                    )
                } else {
                    format!("#!/bin/sh\n{wait}{}", start_linux(launch))
                }
            }
            Step::Mac { staged, bundle } => {
                let previous = bundle.with_file_name(".ROMFetcher previous.app");
                format!(
                    "#!/bin/sh\n# Completes a ROMFetcher update after the app has stopped.\n{wait}\
                     staged={staged}\nbundle={bundle}\nprevious={previous}\n\
                     rm -rf \"$previous\"\n\
                     if [ ! -e \"$bundle\" ] || mv \"$bundle\" \"$previous\"; then\n\
                     \x20 if mv \"$staged\" \"$bundle\"; then rm -rf \"$previous\"\n\
                     \x20 elif [ -e \"$previous\" ]; then mv \"$previous\" \"$bundle\"; fi\n\
                     fi\n\
                     rm -rf \"$staged\"\n\
                     if [ {restart} = 1 ]; then /usr/bin/open -g \"$bundle\" --args {BACKGROUND_FLAG}; fi\n\
                     rm -rf {work}\n",
                    staged = sh(staged),
                    bundle = sh(bundle),
                    previous = sh(&previous),
                )
            }
            Step::AppImage { staged, file } => format!(
                "#!/bin/sh\n# Completes a ROMFetcher update after the app has stopped.\n{wait}\
                 mv -f {staged} {file} || rm -f {staged}\n{start}rm -rf {work}\n",
                staged = sh(staged),
                file = sh(file),
                start = start_linux(file),
            ),
            Step::LinuxUser { package, launch } => format!(
                "#!/bin/sh\n# Completes a ROMFetcher update after the app has stopped.\n{wait}\
                 sh {install}\n{start}rm -rf {work}\n",
                install = sh(&package.join("install.sh")),
                start = start_linux(launch),
            ),
            Step::LinuxFolder { package, dir } => format!(
                "#!/bin/sh\n# Completes a ROMFetcher update after the app has stopped.\n{wait}\
                 cd {package} && find . -type f | while read -r f; do\n\
                 \x20 mkdir -p \"$(dirname {dir}/\"$f\")\"\n\
                 \x20 cp -p \"$f\" {dir}/\"$f.update\" && mv -f {dir}/\"$f.update\" {dir}/\"$f\"\n\
                 done\n{start}rm -rf {work}\n",
                package = sh(package),
                dir = sh(dir),
                start = start_linux(&dir.join("romfetcher")),
            ),
            Step::Windows { new, dir } => format!(
                "# Completes a ROMFetcher update after the app has stopped.\n\
                 $ErrorActionPreference = 'Continue'\n\
                 $processId = {pid}\n$new = {new}\n$dir = {dir}\n$work = {work}\n\
                 while (Get-Process -Id $processId -ErrorAction SilentlyContinue) {{ Start-Sleep -Milliseconds 200 }}\n\
                 # A running program cannot be overwritten, but it can be renamed:\n\
                 # move each old file to .old, then copy the new file.\n\
                 $moved = @()\n\
                 try {{\n\
                 \x20 foreach ($file in Get-ChildItem -LiteralPath $new -File) {{\n\
                 \x20   $target = Join-Path $dir $file.Name\n\
                 \x20   $old = $target + '.old'\n\
                 \x20   Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue\n\
                 \x20   if (Test-Path -LiteralPath $target) {{ Move-Item -LiteralPath $target -Destination $old -Force -ErrorAction Stop; $moved += $target }}\n\
                 \x20   Copy-Item -LiteralPath $file.FullName -Destination $target -Force -ErrorAction Stop\n\
                 \x20 }}\n\
                 }} catch {{\n\
                 \x20 foreach ($target in $moved) {{ Move-Item -LiteralPath ($target + '.old') -Destination $target -Force -ErrorAction SilentlyContinue }}\n\
                 }}\n\
                 if (${restart}) {{ Start-Process -FilePath (Join-Path $dir 'romfetcher.exe') -ArgumentList '{BACKGROUND_FLAG}' -WorkingDirectory $dir }}\n\
                 Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue\n",
                new = ps(new),
                dir = ps(dir),
                work = ps(&self.work),
                restart = if restart == 1 { "true" } else { "false" },
            ),
        }
    }

    /// Write the script and start it, so that it continues after the app
    /// stops. With `restart`, the script starts the app again.
    pub fn hand_over(&self, restart: bool) -> Result<()> {
        fs::create_dir_all(&self.work)?;
        let script = self.script(std::process::id(), restart);
        let mut command = if cfg!(target_os = "windows") {
            let path = self.work.join("handover.ps1");
            fs::write(&path, script)?;
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(path);
            c
        } else {
            let path = self.work.join("handover.sh");
            fs::write(&path, script)?;
            let mut c = Command::new("/bin/sh");
            c.arg(path);
            c
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // A process group of its own, so that the script continues
            // after the app stops.
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // A hidden console: PowerShell without a console stops at once.
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        command
            .spawn()
            .context("could not start the update script")?;
        Ok(())
    }
}

fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = command;
}

/// Remove what an earlier update left: on Windows, the `.old` programs.
pub fn clean_up(install: &Install) {
    if let Install::WindowsFolder(dir) = install
        && let Ok(entries) = fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(".old") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Add a line to `data_dir/update/update.log`.
pub fn log(data_dir: &Path, message: &str) {
    let dir = data_dir.join("update");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("update.log");
    // Keep the log small.
    if fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(file, "{secs} {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(Version::parse("v0.0.2"), Some(Version(0, 0, 2)));
        assert_eq!(Version::parse("1.10.0"), Some(Version(1, 10, 0)));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert!(Version(0, 1, 0) > Version(0, 0, 9));
        assert!(Version(0, 0, 10) > Version(0, 0, 9));
    }

    #[test]
    fn checksums() {
        let hash = "a".repeat(64);
        let text =
            format!("{hash}  ROMFetcher-0.0.2-windows-x64.zip\n{hash} *other.zip\nbad line\n");
        assert_eq!(
            parse_checksums(&text, "ROMFetcher-0.0.2-windows-x64.zip"),
            Some(hash.clone())
        );
        assert_eq!(parse_checksums(&text, "other.zip"), Some(hash));
        assert_eq!(parse_checksums(&text, "missing.zip"), None);
    }

    #[test]
    fn development_builds_do_not_update() {
        let exe = Path::new("/home/u/rom-fetcher/target/release/romfetcher");
        assert_eq!(install_for(exe, None, Some(Path::new("/home/u"))), None);
    }

    #[test]
    fn plain_paths() {
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\C:\Users\u\ROMFetcher\romfetcher.exe")),
            PathBuf::from(r"C:\Users\u\ROMFetcher\romfetcher.exe")
        );
        let unc = PathBuf::from(r"\\?\UNC\server\share\romfetcher.exe");
        assert_eq!(plain_path(unc.clone()), unc);
        assert_eq!(
            plain_path(PathBuf::from("/usr/bin/x")),
            PathBuf::from("/usr/bin/x")
        );
    }

    #[test]
    fn verified_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        write_verified(&b"hello"[..], &path, good).unwrap();
        assert!(write_verified(&b"hullo"[..], &path, good).is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_install() {
        let exe = Path::new(r"C:\Users\u\AppData\Local\Programs\ROMFetcher\romfetcher.exe");
        let install = install_for(exe, None, None).unwrap();
        assert_eq!(
            package_name(Version(0, 0, 3), &install).as_deref(),
            Some("ROMFetcher-0.0.3-windows-x64.zip")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_install() {
        let exe = Path::new("/Applications/ROMFetcher.app/Contents/MacOS/romfetcher");
        assert_eq!(
            install_for(exe, None, None),
            Some(Install::MacBundle("/Applications/ROMFetcher.app".into()))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_installs() {
        let home = Path::new("/home/u");
        assert_eq!(
            install_for(Path::new("/home/u/.local/bin/romfetcher"), None, Some(home)),
            Some(Install::LinuxUser("/home/u/.local/bin".into()))
        );
        let image = Path::new("/home/u/Apps/ROMFetcher.AppImage");
        assert_eq!(
            install_for(
                Path::new("/tmp/.mount_x/usr/bin/romfetcher"),
                Some(image),
                Some(home)
            ),
            Some(Install::LinuxAppImage(image.into()))
        );
    }
}
