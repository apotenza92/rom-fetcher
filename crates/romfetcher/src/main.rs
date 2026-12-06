//! ROMFetcher: one small window to search ROM sites and torrents and
//! download games.
//!
//! The window has a search box, one list of results, a downloads list and a
//! bar with the three settings that matter: the download folder, the
//! preferred region and torrent search. Torrent search runs ROMFetcher's own
//! Prowlarr and FlareSolverr, which it installs in its data folder and stops
//! when the window closes.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod setup;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, Icon, IconName, Root, Sizable as _, Theme, h_flex, v_flex};
use romfetcher_core::download::{VersionOutcome, download_version};
use romfetcher_core::managed;
use romfetcher_core::settings::TorrentAction;
use romfetcher_core::sources::prowlarr::TorrentHit;
use romfetcher_core::torrent::{self, TorrentOutcome};
use romfetcher_core::{AppPaths, Engine, GameGroup, Region, Settings, SourceId};
use setup::{SetupState, SetupView, SharedSetup};

/// The main window. When it closes, the app stops.
static MAIN_WINDOW: OnceLock<WindowId> = OnceLock::new();

const MAX_GAMES: usize = 40;
const MAX_TORRENTS: usize = 25;
/// The regions that the region button steps through.
const REGIONS: [Region; 4] = [Region::Usa, Region::Europe, Region::Japan, Region::World];

#[derive(Clone)]
enum JobState {
    /// A step with no byte count, for example a .torrent file from peers.
    Working(String),
    Running {
        done: u64,
        total: Option<u64>,
    },
    Done {
        message: String,
        path: Option<PathBuf>,
    },
    Failed(String),
}

struct Job {
    title: String,
    state: JobState,
    cancel: Arc<AtomicBool>,
}

type Jobs = Arc<Mutex<Vec<Job>>>;

struct MainView {
    paths: AppPaths,
    settings: Settings,
    engine: Arc<Engine>,
    input: Entity<InputState>,
    searching: bool,
    torrents_pending: bool,
    search_id: u64,
    games_status: Option<String>,
    torrents_status: Option<String>,
    status: SharedString,
    games: Vec<GameGroup>,
    torrents: Vec<TorrentHit>,
    jobs: Jobs,
    /// The torrent search setup, from when it starts.
    setup: Option<SharedSetup>,
    setup_window: Option<WindowHandle<Root>>,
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
        if settings.prowlarr.managed {
            let (p, s) = (paths.clone(), settings.clone());
            cx.background_spawn(async move {
                let _ = managed::ensure_running(&p, &s);
            })
            .detach();
        }
        let status = if settings.prowlarr.configured() {
            "Type a game name and press Enter."
        } else {
            "Type a game name and press Enter. Turn on torrent search below for more results."
        };
        MainView {
            paths,
            settings,
            engine,
            input,
            searching: false,
            torrents_pending: false,
            search_id: 0,
            games_status: None,
            torrents_status: None,
            status: status.into(),
            games: Vec::new(),
            torrents: Vec::new(),
            jobs: Arc::new(Mutex::new(Vec::new())),
            setup: None,
            setup_window: None,
            ticking: false,
            _subscriptions: vec![subscription],
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.paths.settings_file) {
            self.status = format!("Could not save the settings: {e:#}").into();
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_string();
        if query.is_empty() {
            return;
        }
        // A new search replaces the old one; late answers for the old one are dropped.
        self.search_id += 1;
        let id = self.search_id;
        self.searching = true;
        self.games.clear();
        self.torrents.clear();
        self.games_status = None;
        self.torrents_status = None;
        let with_torrents =
            self.settings.prowlarr.configured() && self.settings.source_enabled(SourceId::Prowlarr);
        self.torrents_pending = with_torrents;
        self.status = format!("Searching for \u{201c}{query}\u{201d}\u{2026}").into();
        cx.notify();

        // Sites first: torrent indexers can take a minute, so their results
        // come in a second list when they arrive.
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
                let mut text = format!("{} games", outcome.groups.len());
                if !errors.is_empty() {
                    text.push_str(&format!(" (not answering: {})", errors.join(", ")));
                }
                this.games_status = Some(text);
                this.games = outcome.groups.into_iter().take(MAX_GAMES).collect();
                this.update_status();
                cx.notify();
            })
            .ok();
        })
        .detach();

        if with_torrents {
            let engine = self.engine.clone();
            let settings = self.settings.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_spawn(async move {
                        engine.prowlarr(&settings).map(|p| {
                            p.search(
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
                        Some(Ok(hits)) => {
                            let text = format!("{} torrents", hits.len());
                            this.torrents = hits.into_iter().take(MAX_TORRENTS).collect();
                            text
                        }
                        Some(Err(e)) => format!("torrent search failed: {e:#}"),
                        None => "torrent search is off".into(),
                    });
                    this.update_status();
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn update_status(&mut self) {
        let mut parts: Vec<String> = Vec::new();
        match &self.games_status {
            Some(t) => parts.push(t.clone()),
            None => parts.push("searching sites\u{2026}".into()),
        }
        if self.torrents_pending {
            parts.push("searching torrents\u{2026}".into());
        } else if let Some(t) = &self.torrents_status {
            parts.push(t.clone());
        }
        self.status = parts.join(" \u{b7} ").into();
    }

    fn add_job(&self, title: String, state: JobState) -> (usize, Arc<AtomicBool>) {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut jobs = self.jobs.lock().unwrap();
        jobs.push(Job {
            title,
            state,
            cancel: cancel.clone(),
        });
        (jobs.len() - 1, cancel)
    }

    fn setup_running(&self) -> bool {
        self.setup
            .as_ref()
            .is_some_and(|s| s.lock().unwrap().running())
    }

    fn download_game(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(group) = self.games.get(index) else {
            return;
        };
        let version = group.best().clone();
        if !version.can_download() {
            // A human check or a login: the user finishes it in the browser.
            cx.open_url(&version.best().page_url);
            return;
        }
        let title = format!("{} ({})", group.title, version.label());
        let (id, cancel) = self.add_job(
            title,
            JobState::Running {
                done: 0,
                total: None,
            },
        );
        let jobs = self.jobs.clone();
        let settings = self.settings.clone();
        cx.background_spawn(async move {
            let result =
                download_version(&version, &settings, None, &cancel, &mut |_, done, total| {
                    jobs.lock().unwrap()[id].state = JobState::Running { done, total };
                });
            let state = match result {
                Ok(VersionOutcome::Saved(files)) => JobState::Done {
                    message: if files.iter().all(|f| f.verified) {
                        "Saved, checksum correct".into()
                    } else {
                        "Saved".into()
                    },
                    path: files.first().map(|f| f.path.clone()),
                },
                Ok(VersionOutcome::Cancelled) => JobState::Failed("Cancelled".into()),
                Err(e) => JobState::Failed(format!("{e:#}")),
            };
            jobs.lock().unwrap()[id].state = state;
        })
        .detach();
        self.tick(cx);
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
        let first = match action {
            TorrentAction::Builtin => JobState::Running {
                done: 0,
                total: None,
            },
            TorrentAction::File => JobState::Working("Getting the .torrent file\u{2026}".into()),
            TorrentAction::Open => JobState::Working("Opening\u{2026}".into()),
            TorrentAction::Prowlarr => JobState::Working("Sending\u{2026}".into()),
        };
        let (id, cancel) = self.add_job(hit.raw_title.clone(), first);
        let jobs = self.jobs.clone();
        let settings = self.settings.clone();
        let engine = self.engine.clone();
        let cache = self.paths.cache_dir.clone();
        cx.background_spawn(async move {
            let prowlarr = engine.prowlarr(&settings);
            let dir = settings.target_dir(hit.platform);
            let result = torrent::act(
                action,
                prowlarr.as_ref(),
                &hit.link,
                &hit.title,
                None,
                &dir,
                &cache,
                &settings.torrent,
                &cancel,
                &mut |done, total| {
                    jobs.lock().unwrap()[id].state = JobState::Running {
                        done,
                        total: Some(total),
                    };
                },
            );
            let state = match result {
                Ok(TorrentOutcome::Saved { path, .. }) => JobState::Done {
                    message: "Saved the .torrent file".into(),
                    path: Some(path),
                },
                Ok(TorrentOutcome::Downloaded { files }) => JobState::Done {
                    message: "Saved".into(),
                    path: files.first().cloned(),
                },
                Ok(TorrentOutcome::Opened { app }) => JobState::Done {
                    message: format!("Opened in {}", app.as_deref().unwrap_or("your torrent app")),
                    path: None,
                },
                Ok(TorrentOutcome::SentToProwlarr) => JobState::Done {
                    message: "Sent to Prowlarr".into(),
                    path: None,
                },
                Ok(TorrentOutcome::Cancelled) => JobState::Failed("Cancelled".into()),
                Err(e) => JobState::Failed(format!("{e:#}")),
            };
            jobs.lock().unwrap()[id].state = state;
        })
        .detach();
        self.tick(cx);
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
                        let running = this.jobs.lock().unwrap().iter().any(|j| {
                            matches!(j.state, JobState::Running { .. } | JobState::Working(_))
                        });
                        let busy = running || this.setup_running();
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

    fn next_region(&mut self, cx: &mut Context<Self>) {
        let current = self.settings.region_priority.first().copied();
        let next = match current.and_then(|r| REGIONS.iter().position(|x| *x == r)) {
            Some(i) => REGIONS[(i + 1) % REGIONS.len()],
            None => REGIONS[0],
        };
        let mut order = vec![next];
        order.extend(REGIONS.iter().copied().filter(|r| *r != next));
        self.settings.region_priority = order;
        self.save_settings();
        // Search again so that the best versions follow the new region.
        if !self.games.is_empty() {
            self.search(cx);
        }
        cx.notify();
    }

    fn show_setup_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.setup_window
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let Some(state) = self.setup.clone() else {
            return;
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(560.), px(600.)), cx)),
            titlebar: Some(TitlebarOptions {
                title: Some("Turn on torrent search".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.setup_window = cx
            .open_window(options, |window, cx| {
                let view = cx.new(|cx| SetupView::new(state, cx));
                cx.new(|cx| Root::new(view, window, cx))
            })
            .ok();
    }

    fn set_up_torrents(&mut self, cx: &mut Context<Self>) {
        if self.setup_running() {
            self.show_setup_window(cx);
            return;
        }
        let state: SharedSetup = Arc::new(Mutex::new(SetupState::new()));
        self.setup = Some(state.clone());
        self.setup_window = None;
        self.show_setup_window(cx);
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
                        this.save_settings();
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
                        this.status = text.clone().into();
                        Ok(text)
                    }
                    Err(e) => {
                        this.status = format!("Torrent search setup failed: {e:#}").into();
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

    fn render_game(&self, index: usize, g: &GameGroup, cx: &mut Context<Self>) -> impl IntoElement {
        let v = g.best();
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
        let button = if v.can_download() {
            Button::new(("game", index))
                .label("Download")
                .small()
                .primary()
        } else {
            Button::new(("game", index))
                .label("Open page")
                .small()
                .outline()
        };
        row(
            g.title.clone(),
            g.platform.name().to_string(),
            detail,
            button.on_click(cx.listener(move |this, _, _, cx| this.download_game(index, cx))),
            cx,
        )
    }

    fn render_torrent(
        &self,
        index: usize,
        t: &TorrentHit,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let detail = format!(
            "{}{} \u{b7} {} seeders \u{b7} {}",
            if t.pack { "Pack \u{b7} " } else { "" },
            t.size.map(human_size).unwrap_or("? MB".into()),
            t.seeders.map(|s| s.to_string()).unwrap_or("?".into()),
            t.indexers.join(", ")
        );
        let label = match self.settings.torrent.action {
            TorrentAction::Builtin if !t.pack => "Download",
            TorrentAction::Builtin | TorrentAction::File => "Get .torrent",
            TorrentAction::Open => "Open in torrent app",
            TorrentAction::Prowlarr => "Send to Prowlarr",
        };
        // The full torrent name: it shows the dump format and the region.
        row(
            t.raw_title.clone(),
            t.platform.name().to_string(),
            detail,
            Button::new(("torrent", index))
                .label(label)
                .small()
                .outline()
                .on_click(cx.listener(move |this, _, _, cx| this.get_torrent(index, cx))),
            cx,
        )
    }

    fn render_jobs(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let jobs = self.jobs.lock().unwrap();
        if jobs.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let mut list = v_flex()
            .gap_1()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(theme.border);
        for (i, job) in jobs.iter().enumerate().rev().take(4) {
            let cancelling = job.cancel.load(Ordering::Relaxed);
            let (text, color) = match &job.state {
                _ if cancelling
                    && matches!(job.state, JobState::Running { .. } | JobState::Working(_)) =>
                {
                    ("Cancelling\u{2026}".to_string(), theme.muted_foreground)
                }
                JobState::Working(t) => (t.clone(), theme.muted_foreground),
                JobState::Running { done, total } => (
                    match total {
                        Some(t) if *t > 0 => format!(
                            "{}%  {} of {}",
                            done * 100 / t,
                            human_size(*done),
                            human_size(*t)
                        ),
                        _ => format!("{} so far", human_size(*done)),
                    },
                    theme.muted_foreground,
                ),
                JobState::Done { message, .. } => (message.clone(), theme.success),
                JobState::Failed(e) => (e.clone(), theme.danger),
            };
            let path = match &job.state {
                JobState::Done { path: Some(p), .. } => Some(p.clone()),
                _ => None,
            };
            let cancel = matches!(job.state, JobState::Running { .. } | JobState::Working(_))
                .then(|| job.cancel.clone())
                .filter(|_| !cancelling);
            list = list.child(
                h_flex()
                    .gap_3()
                    .text_sm()
                    .child(div().flex_1().truncate().child(job.title.clone()))
                    .child(
                        div()
                            .text_color(color)
                            .truncate()
                            .max_w(px(380.))
                            .child(text),
                    )
                    .when_some(cancel, |el, cancel| {
                        el.child(
                            Button::new(("cancel", i))
                                .label("Cancel")
                                .xsmall()
                                .ghost()
                                .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed)),
                        )
                    })
                    .when_some(path, |el, path| {
                        el.child(
                            Button::new(("show", i))
                                .label("Show")
                                .xsmall()
                                .ghost()
                                .on_click(move |_, _, cx| cx.reveal_path(&path)),
                        )
                    }),
            );
        }
        Some(list)
    }
}

/// One result row: title and platform, a detail line and a button.
fn row(
    title: String,
    platform: String,
    detail: String,
    button: Button,
    cx: &mut Context<MainView>,
) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .gap_3()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .hover(|s| s.bg(theme.list_hover))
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut list = v_flex().flex_none();
        if self.games.is_empty() && self.torrents.is_empty() && self.search_id > 0 {
            list = list.child(div().p_8().text_color(theme.muted_foreground).child(
                if self.searching || self.torrents_pending {
                    "Searching\u{2026}"
                } else {
                    "No results."
                },
            ));
        }
        let games: Vec<AnyElement> = self
            .games
            .iter()
            .enumerate()
            .map(|(i, g)| self.render_game(i, g, cx).into_any_element())
            .collect();
        list = list.children(games);
        if !self.torrents.is_empty() {
            list = list.child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child("TORRENTS"),
            );
            let torrents: Vec<AnyElement> = self
                .torrents
                .iter()
                .enumerate()
                .map(|(i, t)| self.render_torrent(i, t, cx).into_any_element())
                .collect();
            list = list.children(torrents);
        }

        let region = self
            .settings
            .region_priority
            .first()
            .map(|r| r.label())
            .unwrap_or("Any");
        let torrent_control = if self.setup_running() {
            Button::new("torrents")
                .label("Torrents: setting up\u{2026}")
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.show_setup_window(cx)))
                .into_any_element()
        } else if self.settings.prowlarr.configured() {
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Torrents: on")
                .into_any_element()
        } else {
            Button::new("torrents")
                .label("Turn on torrent search")
                .small()
                .outline()
                .on_click(cx.listener(|this, _, _, cx| this.set_up_torrents(cx)))
                .into_any_element()
        };

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .gap_2()
                    .p_4()
                    .child(div().flex_1().child(Input::new(&self.input)))
                    .child(
                        Button::new("search")
                            .label("Search")
                            .primary()
                            .loading(self.searching)
                            .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .pb_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(self.status.clone()),
            )
            .child(div().border_t_1().border_color(theme.border))
            .child(
                div().flex_1().min_h_0().child(
                    div()
                        .id("results")
                        .size_full()
                        .overflow_y_scrollbar()
                        .child(list),
                ),
            )
            .children(self.render_jobs(cx))
            .child(
                h_flex()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_sm()
                    .child(
                        // The download folder: click it to choose another one.
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .id("folder")
                                    .min_w_0()
                                    .max_w_full()
                                    .gap_1p5()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_color(theme.muted_foreground)
                                    .hover(|s| s.bg(theme.secondary).text_color(theme.foreground))
                                    .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx)))
                                    .child(Icon::new(IconName::Folder).small().flex_none())
                                    .child(div().min_w_0().truncate().child(format!(
                                        "Saves to {}",
                                        self.settings.download_dir.display()
                                    )))
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Change"),
                                    ),
                            )
                            .child({
                                let dir = self.settings.download_dir.clone();
                                Button::new("open-folder")
                                    .label("Open")
                                    .small()
                                    .ghost()
                                    .flex_none()
                                    .on_click(move |_, _, cx| {
                                        let _ = std::fs::create_dir_all(&dir);
                                        cx.open_with_system(&dir);
                                    })
                            }),
                    )
                    .child(
                        Button::new("region")
                            .label(format!("Region: {region}"))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.next_region(cx))),
                    )
                    .child(torrent_control),
            )
    }
}

fn main() {
    let app = gpui_platform::application().with_assets(gpui_component_assets::Assets);
    app.run(move |cx| {
        gpui_component::init(cx);
        Theme::sync_system_appearance(None, cx);
        // Stop ROMFetcher's own Prowlarr and FlareSolverr with the window.
        cx.on_window_closed(|cx, id| {
            if MAIN_WINDOW.get() == Some(&id) || cx.windows().is_empty() {
                managed::stop(&AppPaths::standard());
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(900.), px(640.)), cx)),
            titlebar: Some(TitlebarOptions {
                title: Some("ROMFetcher".into()),
                ..Default::default()
            }),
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
        })
        .detach();
    });
}
