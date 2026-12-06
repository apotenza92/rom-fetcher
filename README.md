# ROMFetcher

ROMFetcher searches several ROM sites at the same time. It merges duplicate files, gives one clean
row for each game, and downloads the version for your preferred region into your own folders.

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
- `crates/romfetcher`: the GPUI desktop app.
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
```

The CLI, the MCP server and the desktop app share one settings file and cache. Set `ROMFETCHER_HOME` to use
another folder (for tests).

## MCP server for AI agents

`romfetcher-cli mcp` runs a Model Context Protocol server on standard input and output. `romfetcher-cli mcp-config`
prints the client configuration with the full path of the executable.

Tools: `search_roms`, `download_rom`, `list_platforms`, `get_settings`, `update_setting`.

Example with Claude Code:

```sh
claude mcp add romfetcher -- /path/to/romfetcher-cli mcp
```

## Build and test

```sh
cargo test -p romfetcher-core -p romfetcher-cli
cargo build --release -p romfetcher -p romfetcher-cli
```
