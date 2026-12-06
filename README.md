# ROMFetcher

ROMFetcher searches several ROM sites at the same time. It merges duplicate files, gives one clean
row for each game, and downloads the version for your preferred region into your own folders.
It is also a companion for [Quiver Launcher](https://github.com/QuiverLauncher/quiver-launcher): it gets
the game files that Quiver ports need, checked against Quiver's own checksums.

ROMFetcher has no window. Use it from a terminal (`romfetcher-cli`), from an AI agent (MCP server), or let
it run beside Quiver (`romfetcher-cli quiver watch`, with desktop notifications).

Private project. Download only games that you have the right to use.

## Sources

| Source | Search | Download | Notes |
| --- | --- | --- | --- |
| Internet Archive (No-Intro and Redump sets) | Local index of 84 sets (about 61,000 files) | Direct, CRC32 and SHA-1 checked | Some sets need an archive.org login; ROMFetcher then opens the page. |
| Vimm's Lair (wiki rating 4/5) | Site search | Browser only | Each game page has a Cloudflare human check. |
| Planet Emulation (wiki rating 4/5) | Site search | Direct | Hosts homebrew, public-domain and freely distributable titles only. |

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
- The best version comes first: preferred region, retail before beta or hack, a version that ROMFetcher can
  download, the latest revision, and the plain release before special editions.

Smart search accepts word prefixes (`mario wor`), small typos (`castlevania symphny`), Roman numerals
(`final fantasy 7`), joined words (`megaman 2`) and initials (`smw`, `ff7`, `loz`).

## Crates

- `crates/romfetcher-core`: search, parsing, deduplication, settings and downloads. No UI.
- `crates/romfetcher-cli`: the `romfetcher-cli` command and its MCP server.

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
```

The CLI and the MCP server share one settings file and cache. Set `ROMFETCHER_HOME` to use
another folder (for tests).

## Quiver Launcher companion

Quiver Launcher has no plugin system, and it never downloads game files itself. Its catalog lists, for each
port, the file it needs (`launcher.setupFiles`) and the SHA-1 or CRC32 of each dump it accepts. At Play,
Quiver looks for the file in your copy folders (Settings, `copyFolders`) and in usual places such as
Downloads, and checks it.

ROMFetcher uses that:

1. It reads Quiver's `library.json`, `installs.json`, `catalog.json` and `settings.json`. It never writes them.
2. For each app in the library that still needs a file, it finds candidates on archive.org: first by the
   No-Intro name in the dump label (`GoldenEye 007 (USA).z64`), then by title, platform and region.
3. It downloads a candidate, unpacks the .zip or .7z, and compares the file's SHA-1, SHA-256 or CRC32 with
   Quiver's list (N64 ROMs in big-endian order, as Quiver does). Files that do not match are deleted.
4. It saves a matching file in Quiver's copy folder for that console (`<folder>/<platform>/`), or in
   ROMFetcher's download folder when Quiver has none. Quiver finds it when you press Play.

```sh
romfetcher-cli quiver status     # what each port needs: given, ready, missing or wrong
romfetcher-cli quiver sync       # get every missing file once
romfetcher-cli quiver watch      # keep running; get files when the Quiver library changes
romfetcher-cli                   # the same as `quiver watch`
```

`watch` checks Quiver's files every 5 seconds and shows a desktop notification when it starts and ends a
download. A file that failed is tried again after one hour. ROMFetcher finds Quiver's data folder in
`%APPDATA%\com.quiverlauncher.app` (Windows), `~/Library/Application Support/com.quiverlauncher.app`
(macOS) or `~/.local/share/com.quiverlauncher.app` (Linux, and the Flatpak's folder). For a portable Quiver,
run `romfetcher-cli settings set quiver_data_dir <folder>`.

Ports that need a folder of game files (for example Xbox or PC ports) are not supported.

### Install ROMFetcher with Quiver

A tag such as `v0.1.0` starts the release workflow. It publishes `ROMFetcher-windows-x64.zip`,
`ROMFetcher-macos-arm64.tar.gz`, `ROMFetcher-macos-x64.tar.gz` and `ROMFetcher-linux-x64.tar.gz`. Quiver
reads the system and processor from these names.

1. In Quiver, open Settings → Advanced and add a GitHub token with read access to this private repository.
2. Add an app, choose **From a git repository**, and enter `apotenza92/rom-fetcher`.
3. Press Play on ROMFetcher. It runs `quiver watch` in a terminal window.

## MCP server for AI agents

`romfetcher-cli mcp` runs a Model Context Protocol server on standard input and output. `romfetcher-cli mcp-config`
prints the client configuration with the full path of the executable.

Tools: `search_roms`, `download_rom`, `quiver_status`, `quiver_fetch`, `list_platforms`, `get_settings`,
`update_setting`. Quiver itself cannot start an agent; an agent uses these tools only when you ask it.

Example with Claude Code:

```sh
claude mcp add romfetcher -- /path/to/romfetcher-cli mcp
```

## Build and test

```sh
cargo test -p romfetcher-core -p romfetcher-cli
cargo build --release -p romfetcher-cli
```
