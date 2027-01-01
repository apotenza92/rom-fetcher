# Changelog

## 0.0.9

- Hide sensitive settings in replies to MCP settings updates.
- Reuse normalised titles when grouping search results.

## 0.0.8

- The window shows the app version at the right end of the tab row. The ROM & ISO Sites and Torrents
  tabs are at the left.
- The window is at least 760 pixels wide, so that all buttons and table columns show.
- The grey notes of a tab (for example "Searching torrent sites…", "Not answering in 20 s: …" and
  "No results on the ROM & ISO sites.") show at the right of the tabs, not above the results. Hold the
  pointer on a long note to see all of it. The note that ROMFetcher searches the torrent sites goes
  away when that search ends.
- Each torrent row has one **Get** button. It opens a menu with **Download .torrent file** (or the
  other `torrent.action`) and **Open magnet link**.
- The torrent table has no "Best match" order. A second click on a column header sorts the other way.
- Values that a site does not give, for example the age, are empty and not "?". A row from more than
  one site shows the oldest date, and rows with no age go last when you sort by Age.

## 0.0.7

- **Torrent links work again.** The current Prowlarr gives a magnet link as a Prowlarr URL, and
  ROMFetcher discarded it. Most torrents then failed with "the result has no magnet link and no
  download URL". If a site gives no working link, ROMFetcher now makes the magnet link from the info hash.
- **The seeder and leecher numbers match the site.** ROMFetcher merged different torrents that had the
  same title and size. It showed the numbers of one torrent and the page of the other. Torrents with
  different info hashes now stay apart. A merged row shows the numbers and the page of the same site.
- The Torrents tab is a **table** with Name, Size, Seeders, Leechers and Age columns. Click a column
  header to sort by it. The table starts sorted by seeders. The Sort menu on that tab is gone.
- Each torrent row has a **Magnet** button. It copies the magnet link and opens it in your torrent
  app. `romfetcher-cli download ... --pick tN --magnet` prints it.
- Titles that a site cuts ("... (CUSA03173) P...") get their missing words from the page URL.
- New platforms for torrents: PlayStation 4, PlayStation 5 and PC (Windows).
- Each torrent site gets 20 seconds instead of 12. The tab names the sites that did not answer.

## 0.0.6

- The Windows icon is larger. Its dark blue body fills the whole square and has a light edge, and
  the cartridge is larger. Earlier, the body had a margin and was almost invisible on a dark taskbar,
  so the icon looked smaller than other icons.

## 0.0.5

- **Sign in to archive.org** on the ROM & ISO tab. 8 archive.org sets (about 10,500 files, for example
  PlayStation Europe, Saturn and Dreamcast) need a free archive.org account. With a sign-in, they
  download directly. Without one, their rows have **Sign in to download**. ROMFetcher keeps only the
  sign-in cookies, not the password. `romfetcher-cli archive sign-in`, `status` and `sign-out` do the
  same from the command line.
- The download icon at the top right is a **Downloads** button. It shows the number of downloads
  that run or wait, for example "Downloads (2)".
- The rows do not change colour when the pointer is on them.
- **Turn off** on the Torrents tab is **Turn off torrents**.
- The log in the **Site check** popup scrolls, and the popup ends above the bottom of the window.
  Earlier, the end of a long log was cut off.
- A version that ROMFetcher can download itself comes before a version in the preferred region that
  needs a login. Earlier, a search for Final Fantasy VI showed the PlayStation version from an
  archive.org set that needs a login first, but Vimm's Lair has the same version for direct download.
- Region lists in a different order are one version: "(Europe, Australia)" and "Australia, Europe".
- An update that waits for the active ROMFetcher window goes ahead when nobody used the keyboard or
  the mouse for 10 minutes. Earlier, a computer that nobody used, with ROMFetcher in front, did not
  update.

## 0.0.4

- Downloads moved to a download button (an arrow into a tray) at the top right, next to **Search**.
  It shows how many downloads run or wait, and opens a Downloads page in place of the tabs and the
  results. The download location, with **Change** and **Open**, moved to that page, above the queue.
- The two result tabs are one switch in the centre, without the underline style. The filters and
  sort orders of the open tab are outlined buttons at the left of their own row below the tabs,
  with no grey band.
- The **Torrent settings** popup is gone. Its controls are on the Torrents tab:
  - When torrent search is off, the tab shows what it is, a **Turn on** button and the setup steps.
  - When torrent search is on, the right end of the filter row has **Site check** (a popup with
    **Check now** and the last check), **Manage sites** and **Turn off**.
- The Windows app has an 8 MB main-thread stack, as Zed has. The debug build ran out of the 1 MB
  default on the Downloads page.

## 0.0.3

- On Windows, the automatic update now puts the new version in place and starts the app again.
  In 0.0.2, the update script got the app folder in the `\\?\C:\...` form, which PowerShell does
  not accept, so the update stopped. Windows copies of 0.0.2 do not update: install 0.0.3 by hand
  one time. macOS and Linux were not affected.

## 0.0.2

- ROMFetcher updates itself, with no questions. It checks for a new release every 10 minutes and
  gets it ready in the background. When its window is not the active window, it restarts into the
  new version behind your other windows. When its window is active, it waits. See "Updates" in the
  README. Versions 0.0.1 and earlier do not update: install 0.0.2 by hand one time.
- FlareSolverr works on macOS. FlareSolverr has no macOS program, so ROMFetcher runs it from its
  Python source with Chrome for Testing, in ROMFetcher's own folder. Vimm's Lair downloads and the
  torrent sites behind Cloudflare checks now work on macOS too.
- On Linux, FlareSolverr starts when another program also uses undetected-chromedriver (for
  example, your own FlareSolverr). Before, it stopped at start with "Text file busy".
- When the app quits in any way (the menu, Cmd+Q, the Dock, AppleScript or a log out), it stops
  its Prowlarr, FlareSolverr and FlareSolverr's Chrome for Testing. Earlier on macOS, Prowlarr and
  FlareSolverr did not stop, because they got a blocked stop signal from the app. A program that
  does not stop in 5 seconds is now forced to stop.
- A new app icon: a Nintendo 64 style cartridge, traced from a real one, with a 1990s N64 style "ROM FETCHER" sticker.
- On macOS 26, the app icon fills the whole icon shape. Earlier, macOS put it small on a grey tile.

## 0.0.1

The first release, for Windows x64, Linux x64 and macOS (Apple silicon and Intel).

- Search ROM and ISO sites (Internet Archive, Vimm's Lair, Planet Emulation) and public torrent sites
  in one window. Results show in two tabs, "ROM & ISO Sites" and "Torrents", with filters and sort
  orders.
- Download games with one click. A game with more than one disc downloads all of its discs.
- Downloads go into a queue, with a Downloads tab to manage it: pause, resume, cancel, retry, move to
  top, "Pause all", "Retry failed" and "Clear finished". "At the same time" sets how many downloads
  run together, and Vimm's Lair and Planet Emulation get one download at a time.
- When a site answers "429 Too Many Requests", all downloads from that site wait for the time that
  the site asks, and then try again. A connection that stops tries again 3 times. The queue
  continues after a restart.
- A download that stops or is paused continues from where it stopped (an HTTP Range request), and
  a multi-disc game does not download its saved discs again. A cancel deletes the partial file.
- `romfetcher-cli download` and the MCP server use the same retry rules as the queue.
- Vimm's Lair downloads work: FlareSolverr passes the site's human check in the background.
- Torrent search sets itself up at the first start. ROMFetcher installs and runs its own Prowlarr and
  FlareSolverr, adds the public sites with console and PC games, and checks the sites each day.
- A torrent result saves its .torrent file by default.
- `romfetcher-cli` gives the same search and downloads on the command line, and an MCP server.
- The macOS app is signed with a Developer ID and notarized. It has a menu bar with Quit (Cmd+Q) and
  Edit. On macOS, FlareSolverr is not available, so Vimm's Lair downloads open the game page.
