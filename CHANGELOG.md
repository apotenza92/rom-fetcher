# Changelog

## 0.0.1

The first release, for Windows x64, Linux x64 and macOS (Apple silicon and Intel).

- Search ROM and ISO sites (Internet Archive, Vimm's Lair, Planet Emulation) and public torrent sites
  in one window. Results show in two tabs, "ROM & ISO Sites" and "Torrents", with filters and sort
  orders.
- Download games with one click. A game with more than one disc downloads all of its discs.
- Vimm's Lair downloads work: FlareSolverr passes the site's human check in the background.
- Torrent search sets itself up at the first start. ROMFetcher installs and runs its own Prowlarr and
  FlareSolverr, adds the public sites with console and PC games, and checks the sites each day.
- A torrent result saves its .torrent file by default.
- `romfetcher-cli` gives the same search and downloads on the command line, and an MCP server.
- The macOS app is signed with a Developer ID and notarized. It has a menu bar with Quit (Cmd+Q) and
  Edit. On macOS, FlareSolverr is not available, so Vimm's Lair downloads open the game page.
