//! ROMFetcher: one small window to search ROM sites and torrents and
//! download games.
//!
//! The window has a search box, two tabs of results (ROM & ISO sites and
//! torrents) and a download button at the top right, which opens the
//! Downloads page: the download folder and the queue. Torrent search runs ROMFetcher's own
//! Prowlarr and FlareSolverr, which it installs in its data folder and stops
//! when the window closes.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod archive;
mod idle;
mod setup;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use archive::ArchivePanel;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme as _, Disableable as _, Root, Sizable as _, Theme, h_flex, v_flex,
};
use romfetcher_core::managed;
use romfetcher_core::queue::{AddError, ItemView, Queue, Snapshot, State, Task};
use romfetcher_core::settings::TorrentAction;
use romfetcher_core::sources::archive_login;
use romfetcher_core::sources::internet_archive::LOGIN_NEEDED;
use romfetcher_core::sources::prowlarr::{self, TorrentHit};
use romfetcher_core::update::{self, Install, Prepared};
use romfetcher_core::{AppPaths, Engine, GameGroup, Platform, Region, Settings, SourceId};
use setup::{SetupState, SharedSetup, SitesPanel};

/// The main window. When it closes, the app stops.
static MAIN_WINDOW: OnceLock<WindowId> = OnceLock::new();

/// An update that is ready and waits for the app to stop.
static PREPARED_UPDATE: Mutex<Option<Prepared>> = Mutex::new(None);
/// How often the app checks for a new release.
const UPDATE_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// An update waits while the ROMFetcher window is in front, but not when
/// nobody used the keyboard or the mouse for this time.
const UPDATE_IDLE: Duration = Duration::from_secs(10 * 60);

/// The smallest window width that shows all buttons and table columns.
const MIN_WINDOW_WIDTH: f32 = 760.;

/// The rows that a tab shows first. Scrolling near the end shows more.
const PAGE: usize = 16;
/// The regions that come first in the region filter.
const MAIN_REGIONS: [Region; 4] = [Region::Usa, Region::Europe, Region::Japan, Region::World];

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultsTab {
    Sites,
    Torrents,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SiteSort {
    Match,
    Title,
    Platform,
}

impl SiteSort {
    const ALL: [SiteSort; 3] = [SiteSort::Match, SiteSort::Title, SiteSort::Platform];

    fn label(self) -> &'static str {
        match self {
            SiteSort::Match => "Best match",
            SiteSort::Title => "Title",
            SiteSort::Platform => "Platform",
        }
    }
}

/// A column of the torrent table. A click on its header sorts by it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TorrentColumn {
    Name,
    Size,
    Seeders,
    Leechers,
    Age,
}

impl TorrentColumn {
    fn label(self) -> &'static str {
        match self {
            TorrentColumn::Name => "Name",
            TorrentColumn::Size => "Size",
            TorrentColumn::Seeders => "Seeders",
            TorrentColumn::Leechers => "Leechers",
            TorrentColumn::Age => "Age",
        }
    }

    /// The first click sorts names A to Z, ages from the newest, and the
    /// other numbers from the largest.
    fn starts_descending(self) -> bool {
        !matches!(self, TorrentColumn::Name | TorrentColumn::Age)
    }

    /// The width of the column. The name column takes the rest.
    fn width(self) -> Option<Pixels> {
        match self {
            TorrentColumn::Name => None,
            TorrentColumn::Size => Some(px(76.)),
            TorrentColumn::Seeders => Some(px(68.)),
            TorrentColumn::Leechers => Some(px(72.)),
            TorrentColumn::Age => Some(px(76.)),
        }
    }
}

const TORRENT_COLUMNS: [TorrentColumn; 5] = [
    TorrentColumn::Name,
    TorrentColumn::Size,
    TorrentColumn::Seeders,
    TorrentColumn::Leechers,
    TorrentColumn::Age,
];
/// The width of the buttons at the end of a torrent row.
const TORRENT_BUTTONS_WIDTH: f32 = 84.;

struct MainView {
    paths: AppPaths,
    settings: Settings,
    engine: Arc<Engine>,
    input: Entity<InputState>,
    searching: bool,
    torrents_pending: bool,
    /// True when the torrent sites were searched for the last query.
    torrents_searched: bool,
    search_id: u64,
    last_query: String,
    games_status: Option<String>,
    torrents_status: Option<String>,
    /// A short message below the search box, for example an error.
    notice: SharedString,
    games: Vec<GameGroup>,
    torrents: Vec<TorrentHit>,
    tab: ResultsTab,
    site_sort: SiteSort,
    /// The sort column of the torrent table and true for descending.
    torrent_sort: (TorrentColumn, bool),
    /// Filters. `None` shows all.
    platform: Option<Platform>,
    region: Option<Region>,
    show_packs: bool,
    /// The rows that the open tab shows now.
    row_limit: usize,
    results_scroll: ScrollHandle,
    /// The Downloads page replaces the search results.
    downloads_open: bool,
    downloads_scroll: ScrollHandle,
    queue: Queue,
    /// The torrent search setup, from when it starts.
    setup: Option<SharedSetup>,
    /// The site check that runs now, or the last one.
    sites_check: Option<SharedSetup>,
    /// The "Site check" popup is open.
    sites_open: bool,
    /// The ROM & ISO sites found nothing, so the torrent sites were searched.
    auto_torrents: bool,
    sites_panel: Option<Entity<SitesPanel>>,
    /// The archive.org sign-in popup is open.
    archive_open: bool,
    archive_panel: Option<Entity<ArchivePanel>>,
    ticking: bool,
    _subscriptions: Vec<Subscription>,
}

impl MainView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paths = AppPaths::standard();
        let settings = Settings::load(&paths.settings_file).unwrap_or_default();
        let engine = Arc::new(Engine::new(&paths, &settings));
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search for a game, for example \"zelda link to the past\" or \"ff7\"")
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.search(cx);
            }
        });
        // Start the managed Prowlarr now, so that the first search is quick.
        if settings.prowlarr.managed && settings.source_enabled(SourceId::Prowlarr) {
            let (p, s) = (paths.clone(), settings.clone());
            cx.background_spawn(async move {
                let _ = managed::ensure_running(&p, &s);
            })
            .detach();
        }
        // Torrent search (Prowlarr and FlareSolverr) comes with the app: the
        // first start installs it in the background. FlareSolverr also
        // passes the human check of Vimm's Lair. A user who turned torrent
        // search off keeps it off.
        if !settings.prowlarr.configured() && settings.source_enabled(SourceId::Prowlarr) {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                this.update(cx, |this, cx| this.set_up_torrents(cx)).ok();
            })
            .detach();
        }
        // Check the torrent sites once a day: add new sites, turn off the
        // sites that do not answer.
        cx.spawn(async move |this, cx| {
            let mut wait = Duration::from_secs(20);
            loop {
                cx.background_executor().timer(wait).await;
                wait = Duration::from_secs(60 * 60);
                let alive = this.update(cx, |this, cx| {
                    let due = this.settings.source_enabled(SourceId::Prowlarr)
                        && managed::sites_check_due(&this.paths, &this.settings);
                    if due {
                        this.check_sites(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        // The download queue continues the downloads of the last session.
        let queue = Queue::start(paths.clone(), engine.clone());
        if queue.busy() {
            cx.spawn(async move |this, cx| {
                this.update(cx, |this, cx| this.tick(cx)).ok();
            })
            .detach();
        }
        MainView {
            paths,
            settings,
            engine,
            input,
            searching: false,
            torrents_pending: false,
            torrents_searched: false,
            search_id: 0,
            last_query: String::new(),
            games_status: None,
            torrents_status: None,
            notice: SharedString::default(),
            games: Vec::new(),
            torrents: Vec::new(),
            tab: ResultsTab::Sites,
            site_sort: SiteSort::Match,
            torrent_sort: (TorrentColumn::Seeders, true),
            platform: None,
            region: None,
            show_packs: true,
            row_limit: PAGE,
            results_scroll: ScrollHandle::new(),
            downloads_open: false,
            downloads_scroll: ScrollHandle::new(),
            queue,
            setup: None,
            sites_check: None,
            sites_open: false,
            auto_torrents: false,
            sites_panel: None,
            archive_open: false,
            archive_panel: None,
            ticking: false,
            _subscriptions: vec![subscription],
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.paths.settings_file) {
            self.notice = format!("Could not save the settings: {e:#}").into();
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_string();
        self.search_for(query, cx);
    }

    fn search_for(&mut self, query: String, cx: &mut Context<Self>) {
        if query.is_empty() {
            return;
        }
        // A new search replaces the old one; late answers for the old one are dropped.
        self.search_id += 1;
        self.auto_torrents = false;
        self.last_query = query.clone();
        let id = self.search_id;
        self.searching = true;
        self.games.clear();
        self.torrents.clear();
        self.tab = ResultsTab::Sites;
        self.downloads_open = false;
        self.platform = None;
        self.reset_rows();
        self.games_status = None;
        self.torrents_status = None;
        self.torrents_pending = false;
        self.torrents_searched = false;
        cx.notify();

        // The ROM & ISO sites. Torrent sites are searched when the user asks
        // (Torrents tab), or when these sites find nothing.
        let engine = self.engine.clone();
        let mut site_settings = self.settings.clone();
        site_settings.sources.insert(SourceId::Prowlarr, false);
        let q = query.clone();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { engine.search(&q, &site_settings) })
                .await;
            this.update(cx, |this, cx| {
                if this.search_id != id {
                    return;
                }
                this.searching = false;
                let errors: Vec<&str> = outcome
                    .reports
                    .iter()
                    .filter(|r| r.error.is_some())
                    .map(|r| r.source.name())
                    .collect();
                this.games_status = Some(if errors.is_empty() {
                    String::new()
                } else {
                    format!("Not answering: {}", errors.join(", "))
                });
                this.games = outcome.groups;
                // Nothing on the ROM & ISO sites: try the torrent sites.
                if this.games.is_empty() && this.torrents_on() {
                    this.tab = ResultsTab::Torrents;
                    this.auto_torrents = true;
                    this.search_torrents(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn torrents_on(&self) -> bool {
        self.settings.prowlarr.configured() && self.settings.source_enabled(SourceId::Prowlarr)
    }

    /// Search the torrent sites for the last query. This runs when the user
    /// asks, or when the ROM & ISO sites find nothing.
    fn search_torrents(&mut self, cx: &mut Context<Self>) {
        if !self.torrents_on() || self.torrents_pending || self.last_query.is_empty() {
            return;
        }
        let id = self.search_id;
        let query = self.last_query.clone();
        self.torrents_searched = true;
        self.torrents_pending = true;
        self.torrents.clear();
        self.torrents_status = None;
        self.reset_rows();
        cx.notify();
        let engine = self.engine.clone();
        let settings = self.settings.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    engine.prowlarr(&settings).map(|p| {
                        p.search_report(
                            &query,
                            &settings.prowlarr.indexers,
                            settings.prowlarr.min_seeders,
                        )
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                if this.search_id != id {
                    return;
                }
                this.torrents_pending = false;
                this.torrents_status = Some(match result {
                    Some(Ok(report)) => {
                        this.torrents = report.hits;
                        if report.missed.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "Not answering in {} s: {}",
                                prowlarr::SITE_WAIT.as_secs(),
                                report.missed.join(", ")
                            )
                        }
                    }
                    Some(Err(e)) => format!("Torrent search failed: {e:#}"),
                    None => "Torrent search is off.".into(),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Open Prowlarr's own page, to add or remove torrent sites. ROMFetcher
    /// starts its Prowlarr first when it does not run.
    fn open_prowlarr(&mut self, cx: &mut Context<Self>) {
        let (paths, settings) = (self.paths.clone(), self.settings.clone());
        let url = settings.prowlarr.url.clone();
        self.notice = "Starting Prowlarr\u{2026}".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if settings.prowlarr.managed {
                        managed::ensure_running(&paths, &settings)
                    } else {
                        Ok(())
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        cx.open_url(&url);
                        this.notice = SharedString::default();
                    }
                    Err(e) => this.notice = format!("Could not start Prowlarr: {e:#}").into(),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Show the first page of rows again, from the top.
    fn reset_rows(&mut self) {
        self.row_limit = PAGE;
        self.results_scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Show more rows when the list is scrolled near its end.
    fn load_more_if_near_end(&mut self, cx: &mut Context<Self>) {
        let max = self.results_scroll.max_offset().y;
        let scrolled = -self.results_scroll.offset().y;
        if max - scrolled < px(400.) {
            self.row_limit += PAGE;
            cx.notify();
        }
    }

    /// The site results to show, as (game index, version index). With a
    /// region filter, the version is the best one for that region.
    fn visible_games(&self) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = self
            .games
            .iter()
            .enumerate()
            .filter(|(_, g)| self.platform.is_none_or(|p| g.platform == p))
            .filter_map(|(i, g)| match self.region {
                None => Some((i, 0)),
                Some(r) => g
                    .versions
                    .iter()
                    .position(|v| {
                        let regions = &v.best().parsed.regions;
                        regions.contains(&r) || regions.contains(&Region::World)
                    })
                    .map(|v| (i, v)),
            })
            .collect();
        match self.site_sort {
            SiteSort::Match => {}
            SiteSort::Title => out.sort_by_key(|(i, _)| self.games[*i].title.to_lowercase()),
            SiteSort::Platform => out.sort_by_key(|(i, _)| self.games[*i].platform.name()),
        }
        out
    }

    /// The torrent results to show, as indexes.
    fn visible_torrents(&self) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .torrents
            .iter()
            .enumerate()
            .filter(|(_, t)| self.platform.is_none_or(|p| t.platform == p))
            .filter(|(_, t)| self.show_packs || !t.pack)
            .map(|(i, _)| i)
            .collect();
        let t = &self.torrents;
        let (column, descending) = self.torrent_sort;
        out.sort_by(|a, b| {
            let (a, b) = (&t[*a], &t[*b]);
            let order = match column {
                TorrentColumn::Name => a.raw_title.to_lowercase().cmp(&b.raw_title.to_lowercase()),
                TorrentColumn::Size => a.size.cmp(&b.size),
                TorrentColumn::Seeders => a.seeders.cmp(&b.seeders),
                TorrentColumn::Leechers => a.leechers.cmp(&b.leechers),
                // An older date is a greater age.
                TorrentColumn::Age => known_date(b).cmp(&known_date(a)),
            };
            if descending { order.reverse() } else { order }
        });
        out
    }

    /// A click on a column header: sort by that column. A second click
    /// sorts the other way.
    fn sort_torrents_by(&mut self, column: TorrentColumn, cx: &mut Context<Self>) {
        self.torrent_sort = match self.torrent_sort {
            (c, d) if c == column => (column, !d),
            _ => (column, column.starts_descending()),
        };
        self.reset_rows();
        cx.notify();
    }

    /// The platforms in the results of the open tab, by name.
    fn result_platforms(&self) -> Vec<Platform> {
        let mut list: Vec<Platform> = match self.tab {
            ResultsTab::Sites => self.games.iter().map(|g| g.platform).collect(),
            ResultsTab::Torrents => self.torrents.iter().map(|t| t.platform).collect(),
        };
        list.sort_by_key(|p| p.name());
        list.dedup();
        list
    }

    /// The regions in the site results: the main regions first.
    fn result_regions(&self) -> Vec<Region> {
        let mut list: Vec<Region> = self
            .games
            .iter()
            .flat_map(|g| g.versions.iter())
            .flat_map(|v| v.best().parsed.regions.iter().copied())
            .collect();
        list.sort_by_key(|r| {
            (
                MAIN_REGIONS
                    .iter()
                    .position(|m| m == r)
                    .unwrap_or(MAIN_REGIONS.len()),
                r.label(),
            )
        });
        list.dedup();
        list
    }

    /// Add a download to the queue.
    fn enqueue(&mut self, title: String, task: Task, cx: &mut Context<Self>) {
        self.notice = match self.queue.add(title, task) {
            Ok(_) if self.queue.snapshot().paused => {
                "Added to the queue. The queue is paused: open Downloads (top right) and click Resume all."
                    .into()
            }
            Ok(_) => SharedString::default(),
            Err(AddError::AlreadyQueued) => "This download is already in the queue.".into(),
        };
        self.tick(cx);
        cx.notify();
    }

    fn setup_running(&self) -> bool {
        self.setup
            .as_ref()
            .is_some_and(|s| s.lock().unwrap().running())
    }

    fn download_game(&mut self, index: usize, version: usize, cx: &mut Context<Self>) {
        let Some(group) = self.games.get(index) else {
            return;
        };
        let Some(version) = group.versions.get(version).cloned() else {
            return;
        };
        if !version.can_download() {
            // A human check or a login: the user finishes it in the browser.
            cx.open_url(&version.best().page_url);
            return;
        }
        let title = format!("{} ({})", group.title, version.label());
        self.enqueue(title, Task::Version(version), cx);
    }

    fn get_torrent(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(hit) = self.torrents.get(index).cloned() else {
            return;
        };
        // A pack holds a whole set: save its .torrent file, and the user
        // chooses the files in a torrent app.
        let action = match self.settings.torrent.action {
            TorrentAction::Builtin if hit.pack => TorrentAction::File,
            a => a,
        };
        self.enqueue(
            hit.raw_title.clone(),
            Task::Torrent {
                name: hit.title.clone(),
                platform: hit.platform,
                link: hit.link.clone(),
                action,
            },
            cx,
        );
    }

    /// Get the magnet link of a torrent, copy it to the clipboard and open
    /// it in the torrent app.
    fn magnet(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(hit) = self.torrents.get(index).cloned() else {
            return;
        };
        self.notice = "Getting the magnet link\u{2026}".into();
        cx.notify();
        let engine = self.engine.clone();
        let settings = self.settings.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let p = engine.prowlarr(&settings);
                    prowlarr::magnet_link(&hit.link, p.as_ref())
                        .map(|m| (m, romfetcher_core::torrent::handler()))
                })
                .await;
            this.update(cx, |this, cx| {
                this.notice = match result {
                    Ok((magnet, app)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(magnet.clone()));
                        match app {
                            Some(app) => {
                                cx.open_url(&magnet);
                                format!("Copied the magnet link and opened it in {app}.").into()
                            }
                            None => "Copied the magnet link. Paste it in your torrent app.".into(),
                        }
                    }
                    Err(e) => format!("Could not get the magnet link: {e:#}").into(),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Redraw while downloads or the setup run.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let busy = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        let busy = this.queue.busy() || this.setup_running();
                        if !busy {
                            this.ticking = false;
                        }
                        busy
                    })
                    .unwrap_or(false);
                if !busy {
                    break;
                }
            }
        })
        .detach();
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
            allowed_extensions: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = answer.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.settings.download_dir = path;
                    this.save_settings();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Open or close the "Site check" popup.
    fn show_site_check(&mut self, open: bool, cx: &mut Context<Self>) {
        self.sites_open = open;
        self.sites_panel = if open {
            let me = cx.weak_entity();
            Some(cx.new(|cx| SitesPanel::new(me, cx)))
        } else {
            None
        };
        cx.notify();
    }

    fn show_archive_sign_in(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.archive_open = open;
        self.archive_panel = if open {
            let me = cx.weak_entity();
            Some(cx.new(|cx| ArchivePanel::new(me, window, cx)))
        } else {
            None
        };
        cx.notify();
    }

    /// The archive.org sign-in changed: search again, so that the results
    /// show the right download buttons and the right best versions.
    pub fn archive_login_changed(&mut self, cx: &mut Context<Self>) {
        if !self.last_query.is_empty() && !self.searching {
            let platform = self.platform;
            self.search_for(self.last_query.clone(), cx);
            self.platform = platform;
        }
        cx.notify();
    }

    fn sites_check_running(&self) -> bool {
        self.sites_check
            .as_ref()
            .is_some_and(|s| s.lock().unwrap().running())
    }

    /// Check the torrent sites now: add new sites, turn off the sites that
    /// do not answer and turn on again the sites that answer.
    fn check_sites(&mut self, cx: &mut Context<Self>) {
        if self.sites_check_running() || self.setup_running() || !self.settings.prowlarr.managed {
            return;
        }
        let state: SharedSetup = Arc::new(Mutex::new(SetupState::sites_only()));
        self.sites_check = Some(state.clone());
        let (paths, settings) = (self.paths.clone(), self.settings.clone());
        cx.spawn(async move |this, cx| {
            let events = state.clone();
            let result = cx
                .background_spawn(async move {
                    managed::check_sites(&paths, &settings, &|event| {
                        events.lock().unwrap().apply(event)
                    })
                })
                .await;
            state
                .lock()
                .unwrap()
                .finish(result.map(|_| String::new()).map_err(|e| format!("{e:#}")));
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
        cx.notify();
    }

    /// Turn torrent search on: set it up the first time, else start it.
    fn turn_on_torrents(&mut self, cx: &mut Context<Self>) {
        if self.settings.prowlarr.configured() {
            self.set_torrents_enabled(true, cx);
        } else {
            self.set_up_torrents(cx);
        }
    }

    /// Turn torrent search on or off. Off stops Prowlarr and FlareSolverr,
    /// but keeps them installed.
    fn set_torrents_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.sources.insert(SourceId::Prowlarr, enabled);
        self.save_settings();
        let (paths, settings) = (self.paths.clone(), self.settings.clone());
        if enabled {
            cx.background_spawn(async move {
                let _ = managed::ensure_running(&paths, &settings);
            })
            .detach();
        } else {
            self.setup = None;
            self.torrents.clear();
            self.torrents_pending = false;
            self.torrents_status = None;
            if settings.prowlarr.managed {
                cx.background_spawn(async move { managed::stop(&paths) })
                    .detach();
            }
        }
        cx.notify();
    }

    /// FlareSolverr is now installed: the Vimm's Lair results in the list
    /// can download, with no new search.
    fn enable_vimm_downloads(&mut self) {
        if !managed::flaresolverr_available(&self.paths) {
            return;
        }
        for mirror in self
            .games
            .iter_mut()
            .flat_map(|g| &mut g.versions)
            .flat_map(|v| &mut v.parts)
            .flat_map(|p| &mut p.mirrors)
            .filter(|m| m.source == SourceId::Vimm)
        {
            if matches!(mirror.fetch, romfetcher_core::Fetch::Browser { .. }) {
                mirror.fetch = romfetcher_core::Fetch::VimmForm {
                    page_url: mirror.page_url.clone(),
                };
            }
        }
    }

    fn set_up_torrents(&mut self, cx: &mut Context<Self>) {
        if self.setup_running() {
            return;
        }
        let state: SharedSetup = Arc::new(Mutex::new(SetupState::new()));
        self.setup = Some(state.clone());
        let paths = self.paths.clone();
        let mut settings = self.settings.clone();
        self.tick(cx);
        cx.spawn(async move |this, cx| {
            let events = state.clone();
            let result = cx
                .background_spawn(async move {
                    let report = managed::install(&paths, &mut settings, true, &|event| {
                        events.lock().unwrap().apply(event)
                    });
                    report.map(|r| (r, settings))
                })
                .await;
            this.update(cx, |this, cx| {
                let outcome = match result {
                    Ok((report, settings)) => {
                        this.settings.prowlarr = settings.prowlarr;
                        this.settings.sources.insert(SourceId::Prowlarr, true);
                        this.save_settings();
                        this.enable_vimm_downloads();
                        let text = match report.indexers_added.len() + report.indexers_failed.len()
                        {
                            0 => "Torrent search is on.".to_string(),
                            _ if report.indexers_failed.is_empty() => {
                                "Torrent search is on. All sites are added.".to_string()
                            }
                            _ => format!(
                                "Torrent search is on. {} sites are not added.",
                                report.indexers_failed.len()
                            ),
                        };
                        Ok(text)
                    }
                    Err(e) => {
                        this.notice = format!("Torrent search setup failed: {e:#}").into();
                        Err(format!("{e:#}"))
                    }
                };
                state.lock().unwrap().finish(outcome);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_game(
        &self,
        index: usize,
        version: usize,
        g: &GameGroup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let v = &g.versions[version];
        let sources: Vec<&str> = g.sources().iter().map(|s| s.name()).collect();
        let others = g.versions.len().saturating_sub(1);
        let size = v
            .total_size()
            .map(|s| format!(" \u{b7} {}", human_size(s)))
            .unwrap_or_default();
        let detail = format!(
            "{}{size} \u{b7} {}{}",
            v.label(),
            sources.join(", "),
            if others == 1 {
                " \u{b7} 1 other version".to_string()
            } else if others > 1 {
                format!(" \u{b7} {others} other versions")
            } else {
                String::new()
            }
        );
        // Download (when ROMFetcher can get the file) and the site's page.
        let page = v.best().page_url.clone();
        // Vimm's Lair downloads need FlareSolverr, which the setup installs.
        let vimm_waits = !v.can_download()
            && self.setup_running()
            && managed::flaresolverr_supported()
            && v.parts
                .iter()
                .flat_map(|p| &p.mirrors)
                .any(|m| m.source == SourceId::Vimm);
        // A set on archive.org that needs a free account.
        let needs_archive_login = !v.can_download()
            && v.parts.iter().flat_map(|p| &p.mirrors).any(|m| {
                matches!(&m.fetch, romfetcher_core::Fetch::Browser { reason } if reason == LOGIN_NEEDED)
            });
        let buttons = h_flex()
            .gap_2()
            .flex_none()
            .items_center()
            .when(vimm_waits, |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Setting up downloads for Vimm's Lair\u{2026}"),
                )
            })
            .when(needs_archive_login, |el| {
                el.child(
                    Button::new(("archive-login", index))
                        .label("Sign in to download")
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_archive_sign_in(true, window, cx)
                        })),
                )
            })
            .when(v.can_download(), |el| {
                el.child(
                    Button::new(("game", index))
                        .label("Download")
                        .small()
                        .primary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.download_game(index, version, cx)
                        })),
                )
            })
            .child(
                Button::new(("page", index))
                    .label("Open page")
                    .small()
                    .outline()
                    .on_click(move |_, _, cx| cx.open_url(&page)),
            );
        row(
            g.title.clone(),
            g.platform.name().to_string(),
            detail,
            buttons,
            cx,
        )
    }

    /// One row of the torrent table.
    fn render_torrent(
        &self,
        index: usize,
        t: &TorrentHit,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let count = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
        let mut detail = vec![t.platform.name().to_string()];
        if t.pack {
            detail.push("Full set".into());
        }
        detail.push(t.indexers.join(", "));
        // The first choice of the Get menu does the torrent.action setting.
        let action_label = match self.settings.torrent.action {
            TorrentAction::Builtin if !t.pack => "Download with ROMFetcher",
            TorrentAction::Builtin | TorrentAction::File => "Download .torrent file",
            TorrentAction::Open => "Open in torrent app",
            TorrentAction::Prowlarr => "Send to Prowlarr",
        };
        let me = cx.entity();
        let cell = |column: TorrentColumn, text: String| {
            div()
                .flex_none()
                .when_some(column.width(), |el, w| el.w(w))
                .text_sm()
                .text_right()
                .child(text)
        };
        // The full torrent name: it shows the dump format and the region. A
        // click on it opens the site's page.
        let page = t.info_url.clone();
        let name = div()
            .id(("torrent-name", index))
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .truncate()
            .child(t.raw_title.clone())
            .when_some(page, |el, url| {
                el.cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(move |_, _, cx| cx.open_url(&url))
            });
        h_flex()
            .id(("torrent-row", index))
            .gap_3()
            .px_4()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex().flex_1().min_w_0().child(name).child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(detail.join(" \u{b7} ")),
                ),
            )
            .child(cell(
                TorrentColumn::Size,
                t.size.map(human_size).unwrap_or_default(),
            ))
            .child(
                cell(TorrentColumn::Seeders, count(t.seeders))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.success),
            )
            .child(cell(TorrentColumn::Leechers, count(t.leechers)).text_color(theme.danger))
            .child(
                cell(
                    TorrentColumn::Age,
                    t.published.as_deref().and_then(age).unwrap_or_default(),
                )
                .text_color(theme.muted_foreground),
            )
            .child(
                h_flex()
                    .flex_none()
                    .w(px(TORRENT_BUTTONS_WIDTH))
                    .justify_end()
                    .gap_1()
                    .child(
                        Button::new(("torrent-get", index))
                            .label("Get")
                            .small()
                            .primary()
                            .dropdown_caret(true)
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, _| {
                                menu.item(PopupMenuItem::new(action_label).on_click(
                                    window.listener_for(&me, move |this, _, _, cx| {
                                        this.get_torrent(index, cx)
                                    }),
                                ))
                                .item(
                                    PopupMenuItem::new("Open magnet link").on_click(
                                        window.listener_for(&me, move |this, _, _, cx| {
                                            this.magnet(index, cx)
                                        }),
                                    ),
                                )
                            }),
                    ),
            )
    }

    /// The column headers of the torrent table. A click sorts by a column.
    fn render_torrent_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut header = h_flex()
            .gap_3()
            .px_4()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground);
        for column in TORRENT_COLUMNS {
            let arrow = match self.torrent_sort {
                (c, true) if c == column => " \u{25bc}",
                (c, false) if c == column => " \u{25b2}",
                _ => "",
            };
            let active = !arrow.is_empty();
            let title = div()
                .id(SharedString::from(format!("sort-{}", column.label())))
                .cursor_pointer()
                .hover(|s| s.text_color(theme.foreground))
                .when(active, |el| el.text_color(theme.foreground))
                .child(format!("{}{arrow}", column.label()))
                .on_click(cx.listener(move |this, _, _, cx| this.sort_torrents_by(column, cx)));
            header = header.child(match column.width() {
                None => h_flex().flex_1().min_w_0().child(title),
                Some(w) => h_flex().flex_none().w(w).justify_end().child(title),
            });
        }
        // The column of the Get buttons has no header.
        header.child(div().flex_none().w(px(TORRENT_BUTTONS_WIDTH)))
    }

    /// One download: title, site, state, buttons and a progress bar. The
    /// compact form (in the strip below the results) has fewer buttons.
    fn download_row(
        &self,
        item: &ItemView,
        snap: &Snapshot,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (text, color) = download_status(item, snap, cx);
        let id = item.id;
        let ix = id as usize;
        let button = |name: &'static str, label: &'static str| {
            Button::new((name, ix)).label(label).small().ghost()
        };
        let mut buttons = h_flex().gap_1().flex_none();
        if !item.stopping {
            match &item.state {
                State::Running { .. } => {
                    if !compact {
                        buttons = buttons.child(button("dl-pause", "Pause").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.queue.pause(id);
                                cx.notify();
                            },
                        )));
                    }
                    buttons = buttons.child(button("dl-cancel", "Cancel").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.queue.cancel(id);
                            cx.notify();
                        },
                    )));
                }
                State::Queued => {
                    if !compact {
                        buttons = buttons
                            .child(button("dl-top", "Move to top").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.queue.move_to_front(id);
                                    cx.notify();
                                },
                            )))
                            .child(button("dl-pause", "Pause").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.queue.pause(id);
                                    cx.notify();
                                },
                            )));
                    }
                    buttons = buttons.child(button("dl-cancel", "Cancel").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.queue.cancel(id);
                            cx.notify();
                        },
                    )));
                }
                State::Waiting { .. } => {
                    buttons = buttons.child(button("dl-now", "Try now").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.queue.retry(id);
                            this.tick(cx);
                            cx.notify();
                        },
                    )));
                    buttons = buttons.child(button("dl-cancel", "Cancel").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.queue.cancel(id);
                            cx.notify();
                        },
                    )));
                }
                State::Paused | State::Failed { .. } | State::Cancelled => {
                    let label = if item.state == State::Paused {
                        "Resume"
                    } else {
                        "Retry"
                    };
                    buttons = buttons.child(button("dl-retry", label).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.queue.retry(id);
                            this.tick(cx);
                            cx.notify();
                        },
                    )));
                    if !compact {
                        buttons = buttons.child(button("dl-remove", "Remove").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.queue.remove(id);
                                cx.notify();
                            }),
                        ));
                    }
                }
                State::Done { path, .. } => {
                    if let Some(path) = path.clone() {
                        buttons = buttons.child(
                            button("dl-show", "Show")
                                .on_click(move |_, _, cx| cx.reveal_path(&path)),
                        );
                    }
                    if !compact {
                        buttons = buttons.child(button("dl-remove", "Remove").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.queue.remove(id);
                                cx.notify();
                            }),
                        ));
                    }
                }
            }
        }
        let fraction = match item.state {
            State::Running {
                done,
                total: Some(total),
                ..
            } if total > 0 => Some((done as f32 / total as f32).clamp(0., 1.)),
            _ => None,
        };
        let failed = matches!(item.state, State::Failed { .. });
        let status = div()
            .text_color(color)
            .max_w(px(if compact { 380. } else { 420. }));
        // An error message is long: show all of it on the Downloads page.
        let status = if failed && !compact {
            status.child(text)
        } else {
            status.truncate().child(text)
        };
        v_flex()
            .gap_1()
            .when(!compact, |el| {
                el.px_4().py_2().border_b_1().border_color(theme.border)
            })
            .child(
                h_flex()
                    .gap_3()
                    .text_sm()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(item.title.clone()))
                            .when(!compact, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(item.lane.name()),
                                )
                            }),
                    )
                    .child(status)
                    .child(buttons),
            )
            .when_some(fraction, |el, f| {
                el.child(
                    div()
                        .h(px(3.))
                        .w_full()
                        .rounded_full()
                        .bg(theme.muted)
                        .child(
                            div()
                                .h_full()
                                .w(relative(f))
                                .rounded_full()
                                .bg(theme.primary),
                        ),
                )
            })
            .into_any_element()
    }

    /// The Downloads page: every download, with buttons for the queue.
    fn render_downloads(&self, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.queue.snapshot();
        let theme = cx.theme().clone();
        let running = snap.count(|s| matches!(s, State::Running { .. }));
        let queued = snap.count(|s| *s == State::Queued);
        let waiting = snap.count(|s| matches!(s, State::Waiting { .. }));
        let paused = snap.count(|s| *s == State::Paused);
        let failed = snap.count(|s| matches!(s, State::Failed { .. }));
        let finished = snap.count(State::finished);

        let mut parts = Vec::new();
        if snap.paused {
            parts.push("Queue paused".to_string());
        }
        if running > 0 {
            parts.push(format!("{running} downloading"));
        }
        if queued > 0 {
            parts.push(format!("{queued} queued"));
        }
        if waiting > 0 {
            parts.push(format!("{waiting} waiting"));
        }
        if paused > 0 {
            parts.push(format!("{paused} paused"));
        }
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        let summary = if parts.is_empty() {
            "No downloads in the queue".to_string()
        } else {
            parts.join(" \u{b7} ")
        };

        let me = cx.entity();
        let max = snap.max_parallel;
        let at_once = Button::new("dl-max")
            .label(format!("At the same time: {max}"))
            .small()
            .ghost()
            .dropdown_menu(move |menu, window, _| {
                (1..=5).fold(menu, |menu, n| {
                    menu.item(
                        PopupMenuItem::new(n.to_string())
                            .checked(n == max)
                            .on_click(window.listener_for(&me, move |this, _, _, cx| {
                                this.settings.max_parallel_downloads = n;
                                this.save_settings();
                                this.queue.set_max_parallel(n);
                                cx.notify();
                            })),
                    )
                })
            });
        let header = h_flex()
            .gap_1()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(summary),
            )
            .child(at_once)
            .child(if snap.paused {
                Button::new("dl-resume-all")
                    .label("Resume all")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.queue.resume_all();
                        this.tick(cx);
                        cx.notify();
                    }))
            } else {
                Button::new("dl-pause-all")
                    .label("Pause all")
                    .small()
                    .ghost()
                    .disabled(running + queued + waiting == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.queue.pause_all();
                        cx.notify();
                    }))
            })
            .when(failed > 0, |el| {
                el.child(
                    Button::new("dl-retry-failed")
                        .label("Retry failed")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.queue.retry_failed();
                            this.tick(cx);
                            cx.notify();
                        })),
                )
            })
            .when(finished > 0, |el| {
                el.child(
                    Button::new("dl-clear")
                        .label("Clear finished")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.queue.clear_finished();
                            cx.notify();
                        })),
                )
            });

        let mut list = v_flex().child(header);
        if snap.items.is_empty() {
            return list
                .child(div().p_8().text_color(theme.muted_foreground).child(
                    "No downloads yet. Click Download on a result, and it joins the queue here.",
                ))
                .into_any_element();
        }
        let section = |title: &'static str| {
            div()
                .px_4()
                .pt_3()
                .pb_1()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(title)
        };
        // Running first, then waiting, queued and paused in queue order.
        let rank = |s: &State| match s {
            State::Running { .. } => 0,
            State::Waiting { .. } => 1,
            State::Queued => 2,
            State::Paused => 3,
            _ => 4,
        };
        let mut open: Vec<&ItemView> = snap.items.iter().filter(|i| !i.state.finished()).collect();
        open.sort_by_key(|i| rank(&i.state));
        if !open.is_empty() {
            list = list.child(section("In progress"));
            for item in open {
                list = list.child(self.download_row(item, &snap, false, cx));
            }
        }
        let done: Vec<&ItemView> = snap
            .items
            .iter()
            .rev()
            .filter(|i| i.state.finished())
            .collect();
        if !done.is_empty() {
            list = list.child(section("Finished"));
            for item in done {
                list = list.child(self.download_row(item, &snap, false, cx));
            }
        }
        list.into_any_element()
    }

    /// The search box, the Search button and, at the top right, the
    /// download button.
    fn render_search_row(&self, active_downloads: usize, cx: &mut Context<Self>) -> AnyElement {
        // The Downloads button at the top right. It opens the Downloads
        // page, and shows how many downloads run or wait.
        let downloads_button = Button::new("downloads")
            .label(if active_downloads > 0 {
                format!("Downloads ({active_downloads})")
            } else {
                "Downloads".to_string()
            })
            .when(self.downloads_open, |b| b.primary())
            .when(!self.downloads_open, |b| b.outline())
            .on_click(cx.listener(|this, _, _, cx| {
                this.downloads_open = !this.downloads_open;
                cx.notify();
            }));
        let search_row = h_flex()
            .gap_2()
            .px_4()
            .pt_4()
            .pb_2()
            .child(div().flex_1().child(Input::new(&self.input)))
            .child(
                Button::new("search")
                    .label("Search")
                    .primary()
                    .loading(self.searching)
                    .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
            )
            .child(downloads_button);
        search_row.into_any_element()
    }

    /// The Downloads page, which replaces the tabs and the results: the
    /// download folder and the queue.
    fn render_downloads_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let bar_button =
            |id: &'static str, label: String| Button::new(id).label(label).small().ghost();
        let dir = self.settings.download_dir.clone();
        v_flex()
            .flex_1()
            .min_h_0()
            .border_t_1()
            .border_color(theme.border)
            .child(
                // The download folder.
                h_flex()
                    .gap_1p5()
                    .px_4()
                    .py_1p5()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(muted)
                    .child(div().min_w_0().truncate().child(format!(
                        "Download location: {}",
                        self.settings.download_dir.display()
                    )))
                    .child(
                        bar_button("folder", "Change".into())
                            .flex_none()
                            .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
                    )
                    .child(
                        bar_button("open-folder", "Open".into())
                            .flex_none()
                            .on_click(move |_, _, cx| {
                                let _ = std::fs::create_dir_all(&dir);
                                cx.open_with_system(&dir);
                            }),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    div()
                        .relative()
                        .size_full()
                        .child(
                            div()
                                .id("downloads-page")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.downloads_scroll)
                                .child(self.render_downloads(cx)),
                        )
                        .vertical_scrollbar(&self.downloads_scroll),
                ),
            )
            .into_any_element()
    }
    /// Below the results: the downloads that run now, and a link to the
    /// Downloads page.
    fn render_download_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.downloads_open {
            return None;
        }
        let snap = self.queue.snapshot();
        let rank = |s: &State| match s {
            State::Running { .. } => 0,
            State::Waiting { .. } => 1,
            State::Queued => 2,
            _ => 3,
        };
        let mut open: Vec<&ItemView> = snap.items.iter().filter(|i| i.state.active()).collect();
        open.sort_by_key(|i| rank(&i.state));
        let mut rows: Vec<&ItemView> = open.iter().take(2).copied().collect();
        if rows.is_empty() {
            // Nothing runs: show the newest download of this session.
            rows.extend(
                snap.items
                    .iter()
                    .rev()
                    .find(|i| i.this_session && i.state.finished()),
            );
        }
        if rows.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let more = open.len().saturating_sub(rows.len());
        let mut strip = v_flex()
            .gap_1()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(theme.border);
        for item in rows {
            strip = strip.child(self.download_row(item, &snap, true, cx));
        }
        let note = if snap.paused {
            "The queue is paused".to_string()
        } else if more > 0 {
            format!("{more} more in the queue")
        } else {
            String::new()
        };
        Some(
            strip
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            div()
                                .flex_1()
                                .text_color(theme.muted_foreground)
                                .child(note),
                        )
                        .child(
                            Button::new("dl-all")
                                .label("All downloads")
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.downloads_open = true;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// The state of a download as text, with its color.
fn download_status(item: &ItemView, snap: &Snapshot, cx: &App) -> (String, Hsla) {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    if item.stopping {
        return ("Stopping\u{2026}".into(), muted);
    }
    let now = romfetcher_core::queue::now();
    let again = if item.attempts > 1 {
        format!(" (try {})", item.attempts)
    } else {
        String::new()
    };
    match &item.state {
        State::Running {
            step: Some(step), ..
        } => (format!("{step}{again}"), muted),
        State::Running { done, total, .. } => (
            match total {
                Some(t) if *t > 0 => format!(
                    "{}%  {} of {}{again}",
                    done * 100 / t,
                    human_size(*done),
                    human_size(*t)
                ),
                _ => format!("{} so far{again}", human_size(*done)),
            },
            muted,
        ),
        State::Queued => match snap.cooldown(item.lane) {
            Some(until) => (
                format!(
                    "Queued, starts in {} \u{b7} {} asked to slow down",
                    human_wait(until.saturating_sub(now)),
                    item.lane.name()
                ),
                theme.warning,
            ),
            None if snap.paused => ("Queued (the queue is paused)".into(), muted),
            None => ("Queued".into(), muted),
        },
        State::Waiting { until, reason } => (
            format!(
                "Next try in {} \u{b7} {reason}",
                human_wait(until.saturating_sub(now))
            ),
            theme.warning,
        ),
        State::Paused => ("Paused".into(), muted),
        State::Done { message, .. } => (message.clone(), theme.success),
        State::Failed { error } => (capitalize(error), theme.danger),
        State::Cancelled => ("Cancelled".into(), muted),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `45 s`, `3 min 20 s` or `1 h 5 min`.
fn human_wait(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 if secs.is_multiple_of(60) => format!("{} min", secs / 60),
        60..3600 => format!("{} min {} s", secs / 60, secs % 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

/// One result row: title and platform, a detail line and a button.
fn row(
    title: String,
    platform: String,
    detail: String,
    button: impl IntoElement,
    cx: &mut Context<MainView>,
) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .gap_3()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .px_1p5()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .text_color(theme.muted_foreground)
                                .child(platform),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(detail),
                ),
        )
        .child(button)
}

/// The age of a torrent from its date (`2023-12-11T05:25:23Z`): `5 days`,
/// `3 months` or `2 years`. Prowlarr gives the search time when a site has
/// no date, so a date in the last 10 minutes shows as unknown.
fn age(published: &str) -> Option<String> {
    let number = |range: std::ops::Range<usize>| published.get(range)?.parse::<i64>().ok();
    let days = days_from_civil(number(0..4)?, number(5..7)?, number(8..10)?);
    let time = number(11..13).unwrap_or(0) * 3600
        + number(14..16).unwrap_or(0) * 60
        + number(17..19).unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let seconds = now - (days * 86_400 + time);
    if seconds < 600 {
        return None;
    }
    let days = seconds / 86_400;
    let plural = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    Some(match days {
        0 => "Today".into(),
        1..31 => plural(days, "day"),
        31..365 => plural(days / 30, "month"),
        _ => plural(days / 365, "year"),
    })
}

/// The date of a torrent, when the site gave one.
fn known_date(t: &TorrentHit) -> Option<&str> {
    t.published.as_deref().filter(|p| age(p).is_some())
}

/// Days from 1970-01-01 to a date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(1.0))
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let dialog_layer = Root::render_dialog_layer(window, cx);
        let muted = theme.muted_foreground;
        let torrents_on = self.torrents_on();
        // Every control in the filter row is the same small outlined
        // button.
        let bar_button =
            |id: &'static str, label: String| Button::new(id).label(label).small().outline();
        let note = |text: String| div().p_8().text_color(muted).child(text);

        let mut list = v_flex().flex_none();
        // The column headers of the torrent table stay above the rows.
        let mut torrent_header = None;
        let mut shown = 0;
        let mut total = 0;
        // The progress or the errors of the open tab. They show in grey at
        // the right of the tabs.
        let mut tab_status: Option<String> = match self.tab {
            ResultsTab::Sites if self.searching => Some("Searching ROM & ISO sites\u{2026}".into()),
            ResultsTab::Sites => self.games_status.clone().filter(|t| !t.is_empty()),
            // When the ROM & ISO sites found nothing, ROMFetcher searches the
            // torrent sites and says so until the search ends.
            ResultsTab::Torrents if self.torrents_pending && self.auto_torrents => {
                Some("No results on the ROM & ISO sites. Searching torrent sites\u{2026}".into())
            }
            ResultsTab::Torrents if self.torrents_pending => {
                Some("Searching torrent sites\u{2026}".into())
            }
            ResultsTab::Torrents => self.torrents_status.clone().filter(|t| !t.is_empty()),
        };
        // A note for an empty tab joins the grey status at the right of the
        // tabs, so that it takes no room from the results.
        let mut add_status = |text: &str| {
            tab_status = Some(match tab_status.take() {
                Some(t) => format!("{text} {t}"),
                None => text.to_string(),
            });
        };
        if self.search_id == 0 && self.tab == ResultsTab::Sites {
            add_status("Type a game name and press Enter.");
        }
        match self.tab {
            ResultsTab::Sites => {
                let visible = self.visible_games();
                total = visible.len();
                let sites_done = self.games_status.is_some();
                if sites_done && visible.is_empty() {
                    add_status(if self.games.is_empty() {
                        "No results on the ROM & ISO sites."
                    } else {
                        "No results with these filters."
                    });
                }
                let rows: Vec<AnyElement> = visible
                    .iter()
                    .take(self.row_limit)
                    .map(|(i, v)| {
                        self.render_game(*i, *v, &self.games[*i], cx)
                            .into_any_element()
                    })
                    .collect();
                shown = rows.len();
                list = list.children(rows);
            }
            ResultsTab::Torrents if !torrents_on => {
                // Torrent search is off, or its setup runs. The tab shows
                // what torrent search is, and the setup steps.
                let running = self.setup_running();
                let mut body = v_flex()
                    .p_8()
                    .gap_3()
                    .items_start()
                    .child(div().text_sm().text_color(muted).child(
                        "Torrent results come from public torrent sites. At its first start, \
                         ROMFetcher installs Prowlarr and FlareSolverr in its own folder. \
                         FlareSolverr also passes the human check of Vimm's Lair. They run only \
                         while ROMFetcher is open.",
                    ))
                    .child(div().font_weight(FontWeight::MEDIUM).child(if running {
                        "Setting up torrent search\u{2026} The first time, this takes a few \
                         minutes."
                    } else {
                        "Torrent search is off."
                    }));
                if !running {
                    body = body.child(
                        Button::new("torrents-on")
                            .label("Turn on")
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.turn_on_torrents(cx))),
                    );
                }
                if let Some(state) = &self.setup {
                    body = body.child(div().pt_2().child(setup::render_log(state, &theme)));
                }
                list = list.child(body);
            }
            ResultsTab::Torrents if !self.torrents_searched => {
                list = list.child(if self.search_id == 0 {
                    note("Search for a game first.".into()).into_any_element()
                } else {
                    v_flex()
                        .p_8()
                        .gap_3()
                        .items_start()
                        .child(div().text_color(muted).child(
                            "Torrent sites are not searched automatically. A search can take a minute.",
                        ))
                        .child(
                            Button::new("search-torrents")
                                .label(format!(
                                    "Search torrent sites for \u{201c}{}\u{201d}",
                                    self.last_query
                                ))
                                .small()
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.search_torrents(cx))),
                        )
                        .into_any_element()
                });
            }
            ResultsTab::Torrents => {
                let visible = self.visible_torrents();
                total = visible.len();
                let done = self.search_id > 0 && !self.torrents_pending;
                if done && visible.is_empty() {
                    add_status(if self.torrents.is_empty() {
                        "No torrents."
                    } else {
                        "No torrents with these filters."
                    });
                }
                if !visible.is_empty() {
                    torrent_header = Some(self.render_torrent_header(cx).into_any_element());
                }
                let rows: Vec<AnyElement> = visible
                    .iter()
                    .take(self.row_limit)
                    .map(|i| {
                        self.render_torrent(*i, &self.torrents[*i], cx)
                            .into_any_element()
                    })
                    .collect();
                shown = rows.len();
                list = list.children(rows);
            }
        }
        let status_label = tab_status.map(|text| {
            let full: SharedString = text.into();
            div()
                .id("tab-status")
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(muted)
                .truncate()
                .child(full.clone())
                .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        });
        if total > shown {
            list = list.child(
                div().px_4().py_3().child(
                    Button::new("more")
                        .label(format!("Show more ({} more)", total - shown))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.row_limit += PAGE;
                            cx.notify();
                        })),
                ),
            );
        }

        // The tabs, with the number of results in each.
        let sites_label = if self.searching {
            "ROM & ISO Sites \u{2026}".to_string()
        } else if self.search_id == 0 {
            "ROM & ISO Sites".to_string()
        } else {
            format!("ROM & ISO Sites ({})", self.games.len())
        };
        let torrents_label = if self.setup_running() {
            "Torrents (setting up\u{2026})".to_string()
        } else if !torrents_on {
            "Torrents (off)".to_string()
        } else if self.torrents_pending {
            "Torrents \u{2026}".to_string()
        } else if !self.torrents_searched {
            "Torrents".to_string()
        } else {
            format!("Torrents ({})", self.torrents.len())
        };
        let active_downloads = self.queue.snapshot().count(State::active);
        let tabs = TabBar::new("tabs")
            .segmented()
            .selected_index(match self.tab {
                ResultsTab::Sites => 0,
                ResultsTab::Torrents => 1,
            })
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.tab = match *ix {
                    0 => ResultsTab::Sites,
                    _ => ResultsTab::Torrents,
                };
                this.platform = None;
                this.reset_rows();
                cx.notify();
            }))
            .child(Tab::new().label(sites_label))
            .child(Tab::new().label(torrents_label));

        let site_check = Popover::new("site-check-popup")
            .anchor(Anchor::TopRight)
            .open(self.sites_open)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| this.show_site_check(*open, cx)))
            .trigger(bar_button(
                "site-check",
                if self.sites_check_running() {
                    "Site check (checking\u{2026})".into()
                } else {
                    "Site check".into()
                },
            ))
            .w(px(540.))
            .children(self.sites_panel.clone());
        let archive_sign_in = Popover::new("archive-sign-in-popup")
            .anchor(Anchor::TopRight)
            .open(self.archive_open)
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                this.show_archive_sign_in(*open, window, cx)
            }))
            .trigger(bar_button(
                "archive-sign-in",
                match archive_login::current() {
                    Some(login) => format!("archive.org: {}", login.user),
                    None => "Sign in to archive.org".into(),
                },
            ))
            .w(px(420.))
            .children(self.archive_panel.clone());
        // Filters and sort for the open tab.
        let me = cx.entity();
        let platforms = self.result_platforms();
        let platform_label = self.platform.map(|p| p.name()).unwrap_or("All");
        let current_platform = self.platform;
        let platform_menu = {
            let me = me.clone();
            bar_button("platform-filter", format!("Platform: {platform_label}")).dropdown_menu(
                move |menu, window, _| {
                    let all = PopupMenuItem::new("All platforms")
                        .checked(current_platform.is_none())
                        .on_click(window.listener_for(&me, |this, _, _, cx| {
                            this.platform = None;
                            this.reset_rows();
                            cx.notify();
                        }));
                    platforms.iter().fold(
                        menu.scrollable(true).max_h(px(420.)).item(all),
                        |menu, p| {
                            let p = *p;
                            menu.item(
                                PopupMenuItem::new(p.name())
                                    .checked(current_platform == Some(p))
                                    .on_click(window.listener_for(&me, move |this, _, _, cx| {
                                        this.platform = Some(p);
                                        this.reset_rows();
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                },
            )
        };
        let mut filters = h_flex().gap_2().child(platform_menu);
        // The right end of the filter row. It holds the archive.org sign-in
        // on the ROM & ISO tab and the torrent search controls on the
        // Torrents tab.
        let mut right_end = h_flex().flex_1().justify_end().gap_2();
        match self.tab {
            ResultsTab::Sites => {
                let regions = self.result_regions();
                let current = self.region;
                let label = current.map(|r| r.label()).unwrap_or("All");
                let me_r = me.clone();
                filters = filters.child(
                    bar_button("region-filter", format!("Region: {label}")).dropdown_menu(
                        move |menu, window, _| {
                            let all = PopupMenuItem::new("All regions")
                                .checked(current.is_none())
                                .on_click(window.listener_for(&me_r, |this, _, _, cx| {
                                    this.region = None;
                                    this.reset_rows();
                                    cx.notify();
                                }));
                            regions.iter().fold(
                                menu.scrollable(true).max_h(px(420.)).item(all),
                                |menu, r| {
                                    let r = *r;
                                    menu.item(
                                        PopupMenuItem::new(r.label())
                                            .checked(current == Some(r))
                                            .on_click(window.listener_for(
                                                &me_r,
                                                move |this, _, _, cx| {
                                                    this.region = Some(r);
                                                    this.reset_rows();
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                },
                            )
                        },
                    ),
                );
                right_end = right_end.child(archive_sign_in);
                let current = self.site_sort;
                let me_s = me.clone();
                filters = filters.child(
                    bar_button("site-sort", format!("Sort: {}", current.label())).dropdown_menu(
                        move |menu, window, _| {
                            SiteSort::ALL.iter().fold(menu, |menu, s| {
                                let s = *s;
                                menu.item(
                                    PopupMenuItem::new(s.label())
                                        .checked(current == s)
                                        .on_click(window.listener_for(
                                            &me_s,
                                            move |this, _, _, cx| {
                                                this.site_sort = s;
                                                this.reset_rows();
                                                cx.notify();
                                            },
                                        )),
                                )
                            })
                        },
                    ),
                );
            }
            ResultsTab::Torrents => {
                let packs = self.show_packs;
                filters = filters.child(
                    bar_button(
                        "packs-filter",
                        if packs {
                            "Full sets: shown"
                        } else {
                            "Full sets: hidden"
                        }
                        .into(),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_packs = !this.show_packs;
                        this.reset_rows();
                        cx.notify();
                    })),
                );
                // The torrent search controls belong to the Torrents tab
                // only, at the right end of its row.
                if torrents_on {
                    if self.settings.prowlarr.managed {
                        right_end = right_end.child(site_check);
                    }
                    right_end = right_end
                        .child(
                            bar_button("manage-sites", "Manage sites".into())
                                .on_click(cx.listener(|this, _, _, cx| this.open_prowlarr(cx))),
                        )
                        .child(
                            bar_button("torrents-off", "Turn off torrents".into()).on_click(
                                cx.listener(|this, _, _, cx| this.set_torrents_enabled(false, cx)),
                            ),
                        );
                }
            }
        }

        let search_row = self.render_search_row(active_downloads, cx);
        let notice = (!self.notice.is_empty()).then(|| {
            div()
                .px_4()
                .pb_1()
                .text_sm()
                .truncate()
                .text_color(muted)
                .child(self.notice.clone())
        });

        let page =
            if self.downloads_open {
                self.render_downloads_page(cx)
            } else {
                v_flex()
                    .flex_1()
                    .min_h_0()
                    // The two result tabs at the left, and the app version
                    // at the right.
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .px_4()
                            .pt_1()
                            .pb_2()
                            .gap_3()
                            .child(tabs)
                            .children(status_label)
                            .child(
                                div()
                                    .flex_none()
                                    .ml_auto()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(concat!("ROMFetcher ", env!("CARGO_PKG_VERSION"))),
                            ),
                    )
                    // The filters of the open tab, on their own row below
                    // the tabs, so that they clearly belong to that tab.
                    .child(
                        // The filters on the left, the torrent search
                        // controls on the right.
                        h_flex()
                            .gap_2()
                            .px_4()
                            .pb_2()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(filters)
                            .child(right_end),
                    )
                    .children(torrent_header)
                    .child(
                        div().flex_1().min_h_0().child(
                            div()
                                .relative()
                                .size_full()
                                .child(
                                    div()
                                        .id("results")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&self.results_scroll)
                                        .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                                            this.load_more_if_near_end(cx)
                                        }))
                                        .child(list),
                                )
                                .vertical_scrollbar(&self.results_scroll),
                        ),
                    )
                    .children(self.render_download_strip(cx))
                    .into_any_element()
            };

        v_flex()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(search_row)
            .children(notice)
            .child(page)
            .children(dialog_layer)
    }
}

actions!(romfetcher, [Quit, HideApp, HideOthers, ShowAll]);

/// The menu bar and its keys. macOS shows the menus. On Windows and Linux,
/// the keys work and the menus are not visible.
fn set_up_menus(cx: &mut App) {
    // cx.quit() runs the `on_app_quit` handler in main(), which stops
    // ROMFetcher's Prowlarr and FlareSolverr.
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
        ]);
    }
    use gpui_component::input as edit;
    cx.set_menus([
        Menu::new("ROMFetcher").items([
            MenuItem::action("Hide ROMFetcher", HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit ROMFetcher", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", edit::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", edit::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", edit::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", edit::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", edit::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", edit::SelectAll, OsAction::SelectAll),
        ]),
    ]);
}

/// Silent updates. The app checks for a new release at the start and then
/// every 10 minutes, and gets it ready in the background. When the main
/// window is not the active window, the app stops, the update script puts
/// the new version in place, and the app starts again behind the other
/// windows. When the window is active, the app waits. If the user quits
/// first, the update goes in place and the app stays closed.
fn start_updates(install: Install, cx: &mut App) {
    let data_dir = AppPaths::standard().data_dir;
    update::clean_up(&install);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(20))
            .await;
        let prepared = loop {
            let (i, d) = (install.clone(), data_dir.clone());
            let result = cx
                .background_spawn(async move { update::prepare(&i, &d) })
                .await;
            match result {
                Ok(Some(prepared)) => {
                    update::log(&data_dir, &format!("version {} is ready", prepared.version));
                    break prepared;
                }
                Ok(None) => {}
                Err(e) => update::log(&data_dir, &format!("update failed: {e:#}")),
            }
            cx.background_executor().timer(UPDATE_INTERVAL).await;
        };
        *PREPARED_UPDATE.lock().unwrap() = Some(prepared);
        // Wait until the user does not use the window: another window is in
        // front, or nobody used the keyboard or the mouse for some time.
        loop {
            let active = cx.update(|cx| {
                let main = MAIN_WINDOW.get().copied();
                cx.windows().iter().any(|w| {
                    Some(w.window_id()) == main
                        && w.update(cx, |_, window, _| window.is_window_active())
                            .unwrap_or(false)
                })
            });
            if !active {
                break;
            }
            let idle = cx.background_spawn(async { idle::idle_time() }).await;
            if idle.is_some_and(|t| t >= UPDATE_IDLE) {
                update::log(
                    &data_dir,
                    "the window is in front, but the computer is idle",
                );
                break;
            }
            cx.background_executor().timer(Duration::from_secs(5)).await;
        }
        let Some(prepared) = PREPARED_UPDATE.lock().unwrap().take() else {
            return;
        };
        match prepared.hand_over(true) {
            Ok(()) => {
                update::log(
                    &data_dir,
                    &format!("restarting into version {}", prepared.version),
                );
                cx.update(|cx| cx.quit());
            }
            Err(e) => update::log(&data_dir, &format!("update failed: {e:#}")),
        }
    })
    .detach();
}

fn main() {
    // After an update, the app starts again behind the other windows.
    let background = std::env::args().any(|a| a == update::BACKGROUND_FLAG);
    let app = gpui_platform::application().with_assets(gpui_component_assets::Assets);
    app.run(move |cx| {
        gpui_component::init(cx);
        Theme::sync_system_appearance(None, cx);
        set_up_menus(cx);
        // Stop ROMFetcher's own Prowlarr and FlareSolverr when the app
        // quits in any way: the menu, Cmd+Q, the Dock, AppleScript or a
        // log out. The window close quits the app.
        cx.on_app_quit(|_| {
            let paths = AppPaths::standard();
            managed::stop(&paths);
            // A user quit with an update ready: put it in place, but do
            // not start the app again.
            if let Some(prepared) = PREPARED_UPDATE.lock().unwrap().take()
                && let Err(e) = prepared.hand_over(false)
            {
                update::log(&paths.data_dir, &format!("update failed: {e:#}"));
            }
            async {}
        })
        .detach();
        cx.on_window_closed(|cx, id| {
            if MAIN_WINDOW.get() == Some(&id) || cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(900.), px(640.)), cx)),
            // Narrower windows cut the buttons of the filter row and the
            // torrent table.
            window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(420.))),
            titlebar: Some(TitlebarOptions {
                title: Some("ROMFetcher".into()),
                ..Default::default()
            }),
            // Linux desktops match the window to romfetcher.desktop.
            app_id: Some("romfetcher".into()),
            focus: !background,
            ..Default::default()
        };
        cx.spawn(async move |cx| {
            let handle = cx
                .open_window(options, |window, cx| {
                    let view = cx.new(|cx| MainView::new(window, cx));
                    let focus = view.read(cx).input.focus_handle(cx);
                    window.focus(&focus, cx);
                    cx.new(|cx| Root::new(view, window, cx))
                })
                .expect("could not open the window");
            let _ = MAIN_WINDOW.set(handle.window_id());
            // Bring the app and its window to the front. macOS can open the
            // window behind other apps, and on X11 a window that never gets
            // the focus can stay black until the mouse moves over it.
            if !background {
                let _ = handle.update(cx, |_, window, cx| {
                    cx.activate(true);
                    window.activate_window();
                });
            }
        })
        .detach();
        if let Some(install) = update::current_install() {
            start_updates(install, cx);
        }
    });
}
