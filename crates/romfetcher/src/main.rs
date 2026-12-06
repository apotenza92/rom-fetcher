//! ROMFetcher: one small window to search ROM sites and torrents and
//! download games.
//!
//! The window has a search box, one list of results, a downloads list and a
//! bar with the three settings that matter: the download folder, the
//! preferred region and torrent search. Torrent search runs ROMFetcher's own
//! Prowlarr and FlareSolverr, which it installs in its data folder and stops
//! when the window closes.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, Root, Sizable as _, Theme, h_flex, v_flex};
use romfetcher_core::download::{VersionOutcome, download_version};
use romfetcher_core::managed;
use romfetcher_core::settings::TorrentAction;
use romfetcher_core::sources::prowlarr::TorrentHit;
use romfetcher_core::torrent::{self, TorrentOutcome};
use romfetcher_core::{AppPaths, Engine, GameGroup, Region, Settings, SourceId};

const MAX_GAMES: usize = 40;
const MAX_TORRENTS: usize = 25;
/// The regions that the region button steps through.
const REGIONS: [Region; 4] = [Region::Usa, Region::Europe, Region::Japan, Region::World];

#[derive(Clone)]
enum JobState {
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
    /// Messages from the torrent search setup while it runs.
    setup: Arc<Mutex<Option<String>>>,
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
            setup: Arc::new(Mutex::new(None)),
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

    fn add_job(&self, title: String) -> usize {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.push(Job {
            title,
            state: JobState::Running {
                done: 0,
                total: None,
            },
        });
        jobs.len() - 1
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
        let id = self.add_job(title);
        let jobs = self.jobs.clone();
        let settings = self.settings.clone();
        cx.background_spawn(async move {
            let cancel = AtomicBool::new(false);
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
        // A pack holds a whole set; the torrent app lets the user choose files.
        let action = if hit.pack {
            TorrentAction::Open
        } else {
            self.settings.torrent.action
        };
        let id = self.add_job(hit.raw_title.clone());
        let jobs = self.jobs.clone();
        let settings = self.settings.clone();
        let engine = self.engine.clone();
        let cache = self.paths.cache_dir.clone();
        cx.background_spawn(async move {
            let prowlarr = engine.prowlarr(&settings);
            let cancel = AtomicBool::new(false);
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
                        let running = this
                            .jobs
                            .lock()
                            .unwrap()
                            .iter()
                            .any(|j| matches!(j.state, JobState::Running { .. }));
                        let busy = running || this.setup.lock().unwrap().is_some();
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

    fn set_up_torrents(&mut self, cx: &mut Context<Self>) {
        if self.setup.lock().unwrap().is_some() {
            return;
        }
        *self.setup.lock().unwrap() = Some("Starting\u{2026}".into());
        let setup = self.setup.clone();
        let paths = self.paths.clone();
        let mut settings = self.settings.clone();
        self.tick(cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let say_to = setup.clone();
                    let report = managed::install(&paths, &mut settings, true, &mut |m| {
                        *say_to.lock().unwrap() = Some(m.trim().to_string());
                    });
                    *setup.lock().unwrap() = None;
                    report.map(|r| (r, settings))
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((report, settings)) => {
                        this.settings.prowlarr = settings.prowlarr;
                        this.save_settings();
                        this.status = format!(
                            "Torrent search is on: {} indexers.",
                            report.indexers_added.len()
                        )
                        .into();
                    }
                    Err(e) => {
                        this.status = format!("Torrent search setup failed: {e:#}").into();
                    }
                }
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
        let label = if t.pack || self.settings.torrent.action == TorrentAction::Open {
            "Open in torrent app"
        } else {
            "Download"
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
            let (text, color) = match &job.state {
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
        if self.games.is_empty() && self.torrents.is_empty() {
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
        let setup_message = self.setup.lock().unwrap().clone();
        let torrent_control = match (&setup_message, self.settings.prowlarr.configured()) {
            (Some(m), _) => div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .truncate()
                .max_w(px(320.))
                .child(format!("Torrents: {m}"))
                .into_any_element(),
            (None, true) => div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Torrents: on")
                .into_any_element(),
            (None, false) => Button::new("torrents")
                .label("Turn on torrent search")
                .small()
                .outline()
                .on_click(cx.listener(|this, _, _, cx| this.set_up_torrents(cx)))
                .into_any_element(),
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
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(format!("Saves to {}", self.settings.download_dir.display())),
                    )
                    .child(
                        Button::new("folder")
                            .label("Change folder")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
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
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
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
            cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| MainView::new(window, cx));
                let focus = view.read(cx).input.focus_handle(cx);
                window.focus(&focus, cx);
                cx.new(|cx| Root::new(view, window, cx))
            })
            .expect("could not open the window");
        })
        .detach();
    });
}
