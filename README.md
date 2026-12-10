# ROMFetcher

ROMFetcher searches several ROM sites at the same time. It merges duplicate files, gives one clean
row for each game, and downloads the version for your preferred region into your own folders.
It can also search torrent sites through its own Prowlarr and FlareSolverr.

Use the window (`romfetcher`), a terminal (`romfetcher-cli`) or an AI agent (MCP server).

Download only games that you have the right to use.

## Install

Download the file for your system from the newest release on the Releases page.

- **Windows x64:** `ROMFetcher-<version>-windows-x64.zip`. Extract the folder, then open
  `romfetcher.exe`. Windows SmartScreen can show "Windows protected your PC", because the app is not
  signed. Click "More info", then "Run anyway".
- **macOS:** `ROMFetcher-<version>-macos-arm64.zip` (Apple silicon) or
  `ROMFetcher-<version>-macos-x64.zip` (Intel). Extract it, then move `ROMFetcher.app` to
  Applications. The app is signed with a Developer ID and notarized by Apple. It needs macOS 12
  or later. The command-line program is `ROMFetcher.app/Contents/MacOS/romfetcher-cli`.
- **Linux x64, one file:** `ROMFetcher-<version>-linux-x64.AppImage`. Make it executable
  (`chmod +x ROMFetcher-*.AppImage`), then open it. If the AppImage does not start, install FUSE
  (the `fuse3` or `libfuse2` package), or run it with `--appimage-extract-and-run`.
- **Linux x64, installed:** `ROMFetcher-<version>-linux-x64.tar.gz`. Extract it, then run
  `./install.sh`. The script puts ROMFetcher in `~/.local/bin` and in the application menu.

The Linux programs need glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36 and later) and a
graphics driver with Vulkan. Check the files against `SHA256SUMS.txt` from the same release.

At the first start, ROMFetcher sets up torrent search in the background (about 500 MB, see "Torrent
search"). FlareSolverr has no macOS program, so on macOS ROMFetcher runs FlareSolverr from its
Python source with Chrome for Testing (about 450 MB). Nothing is installed outside ROMFetcher's folder.

### Updates

ROMFetcher updates itself, with no questions. It checks for a new release at the start and every 10
minutes, then downloads it in the background. The download must match `SHA256SUMS.txt` of the
release. On macOS, the new app must also have ROMFetcher's Developer ID signature and pass
Gatekeeper.

- When the ROMFetcher window is not the active window, the app closes, the new version goes in place
  of the old one, and the app opens again behind your other windows. Downloads in the queue continue.
- When the ROMFetcher window is the active window, the app waits until you use a different window.
  If nobody uses the keyboard or the mouse for 10 minutes, the update goes ahead. (On Linux, the app
  gets the idle time from GNOME or from `xprintidle`. Without them, the app waits.)
- If you quit ROMFetcher first, the new version goes in place and ROMFetcher stays closed.

The update replaces the copy that runs: the app bundle on macOS, the files in the folder of
`romfetcher.exe` on Windows, the AppImage file, or the programs in `~/.local/bin` after `install.sh`.
The update needs write access to that place. The log is `update/update.log` in ROMFetcher's data
folder. Set `ROMFETCHER_NO_UPDATE=1` to stop updates. Builds from source (in a Cargo `target`
folder) do not update.

## Sources

| Source | Search | Download | Notes |
| --- | --- | --- | --- |
| Internet Archive (No-Intro and Redump sets) | Local index of 84 sets (about 61,000 files) | Direct, CRC32 and SHA-1 checked | 8 sets need a free archive.org account. Sign in to archive.org to download them (see below). |
| Vimm's Lair (wiki rating 4/5) | Site search | Direct, all discs of a game | Each game page has a Cloudflare human check. FlareSolverr (it comes with torrent search) passes it in the background, once for each session. Without FlareSolverr, ROMFetcher opens the page in the browser. |
| Planet Emulation (wiki rating 4/5) | Site search | Direct | Hosts homebrew, public-domain and freely distributable titles only. |
| Torrents through Prowlarr (optional) | All public English sites in Prowlarr with console and PC games (1337x, Knaben, The Pirate Bay and more) | Built-in client, your torrent app, or Prowlarr's client | See "Torrent search". |

The site list comes from the 4-dot sites on the Emulation General Wiki
[ROM & ISO sites](https://emulation.gametechwiki.com/index.php/ROM_%26_ISO_sites) page (checked 2026-12-06).
Axekin (4 dots) has bot protection on every page, and RetroGameChampion (4 dots) hosts its sets on archive.org.
Myrient closed on 31 March 2026.

The archive.org set list is in [`crates/romfetcher-core/catalog/internet-archive.json`](crates/romfetcher-core/catalog/internet-archive.json).
Add more sets with the `extra_archive_items` setting.

## Clean-up and deduplication

- Rows for the same file (equal SHA-1, MD5 or CRC32, or equal file name and size) become one version with
  several mirrors.
- The discs of a multi-disc release become one version, and a download gets all the discs.
- Versions of one game on one platform become one row. No-Intro, Redump, TOSEC and Vimm names all give the
  same key: `Legend of Zelda, The - A Link to the Past (USA)` and `The Legend of Zelda: A Link to the Past`
  are one game.
- The best version comes first: a version that ROMFetcher can download itself, the preferred region,
  retail before beta or hack, the latest revision, and the plain release before special editions. A
  version that needs an archive.org login comes after a version in a different region that downloads
  directly.
- Region lists in a different order are the same version: "(Europe, Australia)" on archive.org and
  "Australia, Europe" on Vimm's Lair become one version with two mirrors.

Smart search accepts word prefixes (`mario wor`), small typos (`castlevania symphny`), Roman numerals
(`final fantasy 7`), joined words (`megaman 2`) and initials (`smw`, `ff7`, `loz`).

## The window

The window has a search box, a **Downloads** button at the top right, and two tabs in the centre below
them. Each tab has its own row of filters and sort orders below the tabs.

- **ROM & ISO Sites:** each game row shows the best version for your region and has a **Download**
  button. The right end of the filter row has **Sign in to archive.org** (see "archive.org sign-in").
- **Torrents:** the results from the public torrent sites. When the ROM and ISO sites find nothing,
  ROMFetcher searches the torrent sites and opens this tab. When torrent search is off, the tab has
  a **Turn on** button and shows the setup steps. When it is on, the right end of the filter row has
  **Site check** (the daily site check, with **Check now**), **Manage sites** (opens Prowlarr) and
  **Turn off torrents**. The Site check log scrolls.
- **Downloads** (at the right of **Search**): the button shows how many downloads
  run or wait, and opens the Downloads page in place of the tabs. Click it again, or search, to go
  back. The page shows the download location with **Change** and **Open**, and the download queue. A
  click on **Download** adds the game to the queue. Each row has buttons for its state: pause,
  resume, cancel, retry, move to top, remove and show. The bar above the queue has **At the same
  time** (how many downloads run together), **Pause all**, **Retry failed** and **Clear finished**.

The queue gives each site its own limit: Vimm's Lair and Planet Emulation allow one download at a
time. When a site answers "429 Too Many Requests", all downloads from that site wait for the time that
the site asks (the `Retry-After` header), then try again. A connection that stops tries again 3 times,
with a longer wait each time. A new try, or **Resume** after **Pause**, continues the partial file
(an HTTP Range request) when the site supports it, and a multi-disc game skips the discs that are
already saved. **Cancel** deletes the partial file. The queue is in `queue.json` in the data folder,
so it continues after a restart. `romfetcher-cli download` and the MCP server use the same retry
rules. The strip below the results shows the downloads that run now.

## archive.org sign-in

Some archive.org sets let only signed-in users download: 8 of the 84 sets, with about 10,500 files
(PlayStation Europe, Saturn, Dreamcast, Mega-CD, PC Engine CD, and parts of the PlayStation 2 and
GameCube sets). Without a sign-in, their rows have **Sign in to download**, and a version from a
different site comes first when one exists.

1. Make a free account at [archive.org](https://archive.org/account/signup), if you do not have one.
2. Click **Sign in to archive.org** at the right end of the ROM & ISO filter row (or **Sign in to
   download** on a row).
3. Type the email and the password of the account, then click **Sign in**.

ROMFetcher signs in with the archive.org login service, the same service that the `ia` tool uses. It
keeps only the two sign-in cookies, in `archive-login.json` in the data folder (on Linux and macOS,
only your user can read the file). It does not keep the password. It sends the cookies to archive.org
and its download servers only. The button then shows your archive.org name. Click it, then
**Sign out**, to delete the cookies. From the command line:

```sh
romfetcher-cli archive sign-in you@example.com < password.txt   # the password comes from standard input
romfetcher-cli archive status
romfetcher-cli archive sign-out
```

## Torrent search

At its first start, the app sets up torrent search in the background. (If you turn torrent search off,
it stays off.) ROMFetcher does these steps:

1. It downloads Prowlarr from its GitHub releases into ROMFetcher's own data folder (about 120 MB).
2. It downloads FlareSolverr, which gets past Cloudflare checks. On Windows and Linux x64, it
   downloads the FlareSolverr program from its GitHub releases (about 380 MB). FlareSolverr has no
   macOS program, so on macOS ROMFetcher downloads FlareSolverr's source, a Python from uv and Chrome
   for Testing, all into its own folder (about 450 MB). Chrome runs in its own headless mode, with no
   window.
3. It starts both programs on 127.0.0.1 only: Prowlarr on port 19697 and FlareSolverr on port 8192.
   These are not the default ports of the two programs, so a Prowlarr or FlareSolverr that you run
   already does not collide. Then it adds each indexer that Prowlarr lists as torrent, public, English (en-US), with both the Console and PC
   categories. Examples are 1337x, Knaben, The Pirate Bay, LimeTorrents, kickasstorrents and Uindex.
   Prowlarr tests each site before it is added.
4. It starts them again when needed, and stops them when the window closes.
5. Once a day, it checks the sites again. It adds new sites that match, turns off sites that do not
   answer, and turns on again sites that answer. A site that moved gets a mirror address that answers.
   Click "Check now" in "Site check" on the Torrents tab, or run `romfetcher-cli prowlarr check-sites`, to check now.

Nothing outside ROMFetcher's folder is changed, and ROMFetcher needs no Docker and no server. Open
http://127.0.0.1:19697 while the programs run to add more indexers.

Torrent titles are cleaned (`Super.Mario.3D.World.USA.WiiU-PoWeRUp` gives `Super Mario 3D World`), each gets
a platform, packs (full sets) are marked, and equal torrents from different indexers become one row.
Torrents with different info hashes stay as different rows.

The Torrents tab is a table with the columns **Name**, **Size**, **Seeders**, **Leechers** and **Age**.
The table starts sorted by seeders, the most first. Click a column header to sort by it. Click it again
to sort the other way, and a third time to sort by the best match. **Best match** at the right end of
the headers also sorts by the best match. Click a name to open the torrent's page on its site. Each row has two buttons:

- The first button does the `torrent.action` below (for example **.torrent**).
- **Magnet** copies the magnet link to the clipboard and opens it in your torrent app, if there is one.

What happens with a torrent (setting `torrent.action`):

- `file` (default): ROMFetcher saves the .torrent file in the game's download folder. No game data
  downloads. When a site gives only a magnet link, ROMFetcher gets the metadata (the file list, not the
  game) from peers and writes the .torrent file from it. Open the file in your torrent app.
- `builtin`: ROMFetcher downloads it with its own client (librqbit). From a pack it can get one
  file, for example `GoldenEye 007 (USA).zip` from a full No-Intro set (CLI and MCP: `--file NAME`).
  The window shows a Cancel button for each download.
- `open`: the magnet link or .torrent file opens in your torrent app.
- `prowlarr`: Prowlarr sends it to its own download client.

CAUTION: The built-in client connects to other peers from your own internet address. The `file` action
also does this for a magnet link, but it gets only the metadata. Set
`torrent.bind_interface` to a VPN network adapter (Linux and macOS), or use `open` with a torrent app that
uses a VPN. Some internet providers block torrent sites by DNS; Prowlarr then cannot reach those indexers.

To use a Prowlarr that you already run, enter its URL and API key:
`romfetcher-cli prowlarr connect https://prowlarr.example.com --key KEY`.

## Crates

- `crates/romfetcher`: the GPUI window.
- `crates/romfetcher-core`: search, parsing, deduplication, settings, downloads, torrents and the managed
  Prowlarr. No UI.
- `crates/romfetcher-cli`: the `romfetcher-cli` command and its MCP server.
- `crates/ztracing-shim`: an Apache-2.0 replacement for Zed's GPL tracing facade (as in Butter Paper).

GPUI and GPUI Component use the same pinned forks as Butter Paper (`apotenza92/zed`, `apotenza92/gpui-kit`).

## CLI

```sh
romfetcher-cli search "zelda link to the past"
romfetcher-cli search ff7 --platform ps1 --json
romfetcher-cli download tetris --platform gb            # best version of result 1
romfetcher-cli download "final fantasy 7" --pick 1.2    # second version of result 1
romfetcher-cli settings set regions usa,europe,japan
romfetcher-cli settings set download_dir D:/ROMs
romfetcher-cli settings set platform_dir.gba D:/ROMs/GBA
romfetcher-cli index --refresh

romfetcher-cli prowlarr setup                          # turn on torrent search
romfetcher-cli prowlarr check-sites                    # add new sites, turn off sites that fail
romfetcher-cli search "mario kart wii"                 # torrents are listed as t1, t2, ...
romfetcher-cli download "mario kart wii" --pick t1     # built-in client
romfetcher-cli files "no-intro nintendo 64" --pick t1  # list the files in a pack
romfetcher-cli download "no-intro nintendo 64" --pick t1 --file "GoldenEye 007 (USA)"
romfetcher-cli download "mario kart wii" --pick t1 --open   # open in your torrent app
romfetcher-cli download "mario kart wii" --pick t1 --magnet # print the magnet link
romfetcher-cli torrent "magnet:?xt=..." --list         # any magnet link or .torrent URL
```

The window, the CLI and the MCP server share one settings file and cache. Set `ROMFETCHER_HOME` to use
another folder (for tests).

## MCP server for AI agents

`romfetcher-cli mcp` runs a Model Context Protocol server on standard input and output. `romfetcher-cli mcp-config`
prints the client configuration with the full path of the executable.

Tools: `search_roms`, `download_rom`, `list_torrent_files`, `list_platforms`, `get_settings`,
`update_setting`. An agent uses these tools only when you ask it. `get_settings` does not show the
Prowlarr API key.

Example with Claude Code:

```sh
claude mcp add romfetcher -- /path/to/romfetcher-cli mcp
```

## Build and test

```sh
cargo test -p romfetcher-core -p romfetcher-cli
cargo build --release -p romfetcher -p romfetcher-cli
```

To make a release, set the version in the `Cargo.toml` files, add a section to `CHANGELOG.md`, then
push a tag such as `v0.0.1`. The `Release` workflow builds Windows x64 and Linux x64, runs the
packages on clean machines (the window, a search, and the Prowlarr and FlareSolverr setup), and then
publishes the release. Run the workflow by hand to build and test without a release.
