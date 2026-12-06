//! The download queue.
//!
//! - Downloads wait their turn. `Settings::max_parallel_downloads` sets how
//!   many run at the same time, and each site has its own limit (Vimm's Lair
//!   allows one download at a time).
//! - When a site answers "429 Too Many Requests" (or 503 with Retry-After),
//!   the whole site pauses for the time that it asks, and the download tries
//!   again after it. The other sites continue.
//! - A connection that stops or times out tries again 3 times, with a longer
//!   wait each time.
//! - The queue is saved in `queue.json`, so it continues after a restart.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::download::{
    Control, Interrupted, SavedFile, VersionOutcome, discard_partials, download_parts,
};
use crate::engine::Engine;
use crate::group::Version;
use crate::http::StatusError;
use crate::model::{Fetch, SourceId};
use crate::platform::Platform;
use crate::settings::{AppPaths, Settings, TorrentAction};
use crate::sources::prowlarr::TorrentLink;
use crate::torrent::{self, TorrentOutcome};

/// Tries for a connection that stops. The first try counts.
const NETWORK_TRIES: u32 = 4;
/// Tries for a site that asks to wait. The first try counts.
const RATE_LIMIT_TRIES: u32 = 8;
/// Finished items that the queue keeps.
const HISTORY: usize = 200;

/// What to download.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Task {
    /// A game from a ROM or ISO site: all its discs.
    Version(Version),
    Torrent {
        name: String,
        platform: Platform,
        link: TorrentLink,
        action: TorrentAction,
    },
}

impl Task {
    fn lane(&self) -> Lane {
        match self {
            Task::Version(v) => Lane::Site(
                v.parts
                    .iter()
                    .find_map(|p| p.downloadable())
                    .map(|e| e.source)
                    .unwrap_or(v.best().source),
            ),
            Task::Torrent { .. } => Lane::Torrent,
        }
    }

    /// The text for the first step, before bytes arrive.
    fn first_step(&self) -> Option<String> {
        match self {
            Task::Version(v) => v
                .parts
                .iter()
                .filter_map(|p| p.downloadable())
                .any(|e| matches!(e.fetch, Fetch::VimmForm { .. }))
                .then(|| "Opening the Vimm's Lair page\u{2026}".to_string()),
            Task::Torrent { action, .. } => match action {
                TorrentAction::Builtin => None,
                TorrentAction::File => Some("Getting the .torrent file\u{2026}".into()),
                TorrentAction::Open => Some("Opening\u{2026}".into()),
                TorrentAction::Prowlarr => Some("Sending\u{2026}".into()),
            },
        }
    }

    /// Two tasks that download the same thing.
    fn same_as(&self, other: &Task) -> bool {
        match (self, other) {
            (Task::Version(a), Task::Version(b)) => {
                a.parts.len() == b.parts.len()
                    && a.parts
                        .iter()
                        .zip(&b.parts)
                        .all(|(x, y)| x.best().page_url == y.best().page_url)
            }
            (
                Task::Torrent {
                    link: a, action: x, ..
                },
                Task::Torrent {
                    link: b, action: y, ..
                },
            ) => x == y && a.guid == b.guid,
            _ => false,
        }
    }
}

/// Downloads from one lane share a limit and a pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lane {
    Site(SourceId),
    Torrent,
}

impl Lane {
    pub fn name(self) -> &'static str {
        match self {
            Lane::Site(s) => s.name(),
            Lane::Torrent => "Torrent",
        }
    }

    /// How many downloads from this lane can run at the same time.
    fn limit(self) -> usize {
        match self {
            // Vimm's Lair and Planet Emulation allow one download at a time.
            Lane::Site(SourceId::Vimm | SourceId::PlanetEmu) => 1,
            Lane::Site(_) => 3,
            Lane::Torrent => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum State {
    /// Waits for a free place.
    Queued,
    /// Waits until `until` (Unix seconds), then joins the queue again.
    Waiting {
        until: u64,
        reason: String,
    },
    Running {
        /// A step with no byte count, for example "Opening the page".
        step: Option<String>,
        done: u64,
        total: Option<u64>,
    },
    Paused,
    Done {
        message: String,
        path: Option<PathBuf>,
    },
    Failed {
        error: String,
    },
    Cancelled,
}

impl State {
    /// Queued, waiting or running.
    pub fn active(&self) -> bool {
        matches!(
            self,
            State::Queued | State::Waiting { .. } | State::Running { .. }
        )
    }

    pub fn finished(&self) -> bool {
        matches!(
            self,
            State::Done { .. } | State::Failed { .. } | State::Cancelled
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopAs {
    Pause,
    Cancel,
    Remove,
}

#[derive(Debug, Serialize, Deserialize)]
struct Item {
    id: u64,
    title: String,
    lane: Lane,
    task: Task,
    state: State,
    /// Tries that started, for the current run of tries.
    attempts: u32,
    /// The discs that an earlier try saved. A new try skips them.
    #[serde(default)]
    saved: Vec<SavedFile>,
    #[serde(skip)]
    control: Arc<Control>,
    #[serde(skip)]
    stop_as: Option<StopAs>,
}

/// One row for display.
#[derive(Clone, Debug)]
pub struct ItemView {
    pub id: u64,
    pub title: String,
    pub lane: Lane,
    pub state: State,
    pub attempts: u32,
    /// True while a pause or a cancel waits for the download to stop.
    pub stopping: bool,
    /// Added after this program started.
    pub this_session: bool,
}

/// The queue as the window shows it.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub items: Vec<ItemView>,
    /// True when "Pause all" is on.
    pub paused: bool,
    pub max_parallel: usize,
    /// Sites that asked to wait: the lane and until when (Unix seconds).
    pub cooldowns: Vec<(Lane, u64)>,
}

impl Snapshot {
    pub fn count(&self, f: impl Fn(&State) -> bool) -> usize {
        self.items.iter().filter(|i| f(&i.state)).count()
    }

    pub fn cooldown(&self, lane: Lane) -> Option<u64> {
        self.cooldowns
            .iter()
            .find(|(l, _)| *l == lane)
            .map(|(_, until)| *until)
    }
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct Saved {
    items: Vec<Item>,
    #[serde(default)]
    paused: bool,
}

struct Inner {
    items: Vec<Item>,
    next_id: u64,
    first_session_id: u64,
    cooldowns: HashMap<Lane, u64>,
    paused: bool,
    max_parallel: usize,
    save_needed: bool,
    /// Changes each time something changes, so the window knows when to draw.
    generation: u64,
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    file: PathBuf,
    paths: AppPaths,
    engine: Arc<Engine>,
}

/// The download queue. Clones share one queue.
#[derive(Clone)]
pub struct Queue {
    shared: Arc<Shared>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AddError {
    /// The same download is already in the queue.
    AlreadyQueued,
}

impl Queue {
    /// Load the saved queue and start the scheduler thread.
    pub fn start(paths: AppPaths, engine: Arc<Engine>) -> Queue {
        let file = paths.data_dir.join("queue.json");
        let saved: Saved = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut items = saved.items;
        for item in &mut items {
            item.control = Arc::default();
            // A download that ran when the program stopped starts again.
            if matches!(item.state, State::Running { .. }) {
                item.state = State::Queued;
                item.attempts = 0;
            }
        }
        let next_id = items.iter().map(|i| i.id + 1).max().unwrap_or(1);
        let max_parallel = Settings::load(&paths.settings_file)
            .map(|s| s.max_parallel_downloads)
            .unwrap_or(2)
            .max(1);
        let queue = Queue {
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    items,
                    next_id,
                    first_session_id: next_id,
                    cooldowns: HashMap::new(),
                    paused: saved.paused,
                    max_parallel,
                    save_needed: false,
                    generation: 1,
                }),
                wake: Condvar::new(),
                file,
                paths,
                engine,
            }),
        };
        let scheduler = queue.clone();
        std::thread::Builder::new()
            .name("download-queue".into())
            .spawn(move || scheduler.schedule())
            .expect("could not start the download queue");
        queue
    }

    /// Add a download at the end of the queue.
    pub fn add(&self, title: String, task: Task) -> Result<u64, AddError> {
        let mut g = self.lock();
        if g.items
            .iter()
            .any(|i| i.state.active() && i.task.same_as(&task))
        {
            return Err(AddError::AlreadyQueued);
        }
        let id = g.next_id;
        g.next_id += 1;
        let lane = task.lane();
        g.items.push(Item {
            id,
            title,
            lane,
            task,
            state: State::Queued,
            attempts: 0,
            saved: Vec::new(),
            control: Arc::default(),
            stop_as: None,
        });
        self.changed(&mut g);
        Ok(id)
    }

    pub fn snapshot(&self) -> Snapshot {
        let g = self.lock();
        let now = now();
        Snapshot {
            items: g
                .items
                .iter()
                .map(|i| ItemView {
                    id: i.id,
                    title: i.title.clone(),
                    lane: i.lane,
                    state: i.state.clone(),
                    attempts: i.attempts,
                    stopping: i.stop_as.is_some(),
                    this_session: i.id >= g.first_session_id,
                })
                .collect(),
            paused: g.paused,
            max_parallel: g.max_parallel,
            cooldowns: g
                .cooldowns
                .iter()
                .filter(|(_, until)| **until > now)
                .map(|(l, u)| (*l, *u))
                .collect(),
        }
    }

    /// Changes each time the queue changes.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// True while a download is queued, waits or runs.
    pub fn busy(&self) -> bool {
        self.lock().items.iter().any(|i| i.state.active())
    }

    /// Stop a download and keep it in the queue as paused.
    pub fn pause(&self, id: u64) {
        self.stop(id, StopAs::Pause);
    }

    /// Stop a download. It stays in the list as cancelled.
    pub fn cancel(&self, id: u64) {
        self.stop(id, StopAs::Cancel);
    }

    /// Remove an item from the list. A running download stops first.
    pub fn remove(&self, id: u64) {
        self.stop(id, StopAs::Remove);
    }

    fn stop(&self, id: u64, how: StopAs) {
        let mut g = self.lock();
        let Some(pos) = g.items.iter().position(|i| i.id == id) else {
            return;
        };
        let item = &mut g.items[pos];
        if matches!(item.state, State::Running { .. }) {
            // The worker sets the final state when the download stops. A
            // pause keeps the partial file for the next try.
            item.stop_as = Some(how);
            item.control
                .keep_partial
                .store(how == StopAs::Pause, Ordering::Relaxed);
            item.control.cancel.store(true, Ordering::Relaxed);
            self.changed(&mut g);
            return;
        }
        let cancels = how != StopAs::Pause
            && (item.state.active() || matches!(item.state, State::Paused | State::Failed { .. }));
        if cancels {
            // A cancelled download starts from the beginning next time.
            self.discard(item);
        }
        if how == StopAs::Remove {
            g.items.remove(pos);
        } else if item.state.active() {
            item.state = match how {
                StopAs::Pause => State::Paused,
                _ => State::Cancelled,
            };
        } else if how == StopAs::Cancel && item.state == State::Paused {
            item.state = State::Cancelled;
        }
        self.changed(&mut g);
    }

    /// Delete the partial files and forget the saved discs of an item.
    fn discard(&self, item: &mut Item) {
        if let Task::Version(version) = &item.task {
            let settings = Settings::load(&self.shared.paths.settings_file).unwrap_or_default();
            discard_partials(version, &settings, None);
        }
        item.saved.clear();
    }

    /// Put a paused, failed or cancelled download back in the queue. A
    /// download that waits tries again now.
    pub fn retry(&self, id: u64) {
        let mut g = self.lock();
        let Some(pos) = g.items.iter().position(|i| i.id == id) else {
            return;
        };
        let item = &mut g.items[pos];
        if !matches!(
            item.state,
            State::Paused | State::Failed { .. } | State::Cancelled | State::Waiting { .. }
        ) {
            return;
        }
        let waited = matches!(item.state, State::Waiting { .. });
        let lane = item.lane;
        item.state = State::Queued;
        item.attempts = 0;
        if waited {
            // "Try now" also ends the pause of the site.
            g.cooldowns.remove(&lane);
        }
        self.changed(&mut g);
    }

    /// Retry every failed download.
    pub fn retry_failed(&self) {
        let mut g = self.lock();
        for item in &mut g.items {
            if matches!(item.state, State::Failed { .. }) {
                item.state = State::Queued;
                item.attempts = 0;
            }
        }
        self.changed(&mut g);
    }

    /// Remove the finished items (done, failed and cancelled) from the list.
    pub fn clear_finished(&self) {
        let mut g = self.lock();
        g.items.retain(|i| !i.state.finished());
        self.changed(&mut g);
    }

    /// Stop the queue: running downloads pause, and no download starts.
    pub fn pause_all(&self) {
        let mut g = self.lock();
        g.paused = true;
        for item in &mut g.items {
            if matches!(item.state, State::Running { .. }) {
                item.stop_as = Some(StopAs::Pause);
                item.control.keep_partial.store(true, Ordering::Relaxed);
                item.control.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.changed(&mut g);
    }

    /// Start the queue again. Paused downloads join the queue.
    pub fn resume_all(&self) {
        let mut g = self.lock();
        g.paused = false;
        for item in &mut g.items {
            if item.state == State::Paused {
                item.state = State::Queued;
                item.attempts = 0;
            }
        }
        self.changed(&mut g);
    }

    /// Move an item to the start of the queue.
    pub fn move_to_front(&self, id: u64) {
        let mut g = self.lock();
        if let Some(pos) = g.items.iter().position(|i| i.id == id) {
            let item = g.items.remove(pos);
            g.items.insert(0, item);
            self.changed(&mut g);
        }
    }

    pub fn set_max_parallel(&self, n: usize) {
        let mut g = self.lock();
        g.max_parallel = n.max(1);
        self.changed(&mut g);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.shared.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn changed(&self, g: &mut Inner) {
        g.generation += 1;
        g.save_needed = true;
        self.shared.wake.notify_all();
    }

    /// The scheduler: start downloads when there is room, and save the queue.
    fn schedule(self) {
        let mut g = self.lock();
        loop {
            let now = now();
            g.cooldowns.retain(|_, until| *until > now);
            let mut woke = false;
            for item in &mut g.items {
                if let State::Waiting { until, .. } = item.state
                    && until <= now
                {
                    item.state = State::Queued;
                    woke = true;
                }
            }
            if woke {
                g.generation += 1;
            }
            if !g.paused {
                self.start_ready(&mut g);
            }
            if g.save_needed {
                g.save_needed = false;
                let text = save_text(&g);
                drop(g);
                if let Some(text) = text {
                    write_atomic(&self.shared.file, &text);
                }
                g = self.lock();
                continue;
            }
            g = self
                .shared
                .wake
                .wait_timeout(g, Duration::from_secs(1))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn start_ready(&self, g: &mut Inner) {
        let mut running = 0;
        let mut per_lane: HashMap<Lane, usize> = HashMap::new();
        for item in &g.items {
            if matches!(item.state, State::Running { .. }) {
                running += 1;
                *per_lane.entry(item.lane).or_default() += 1;
            }
        }
        for pos in 0..g.items.len() {
            if running >= g.max_parallel {
                break;
            }
            let lane = g.items[pos].lane;
            if g.items[pos].state != State::Queued
                || g.cooldowns.contains_key(&lane)
                || per_lane.get(&lane).copied().unwrap_or(0) >= lane.limit()
            {
                continue;
            }
            running += 1;
            *per_lane.entry(lane).or_default() += 1;
            let item = &mut g.items[pos];
            item.attempts += 1;
            item.control = Arc::default();
            item.stop_as = None;
            item.state = State::Running {
                step: item.task.first_step(),
                done: 0,
                total: None,
            };
            let (id, task, control, first) = (
                item.id,
                item.task.clone(),
                item.control.clone(),
                item.saved.len(),
            );
            g.generation += 1;
            g.save_needed = true;
            let queue = self.clone();
            std::thread::Builder::new()
                .name(format!("download-{id}"))
                .spawn(move || queue.work(id, task, control, first))
                .expect("could not start a download thread");
        }
    }

    fn work(self, id: u64, task: Task, control: Arc<Control>, first: usize) {
        let progress_queue = self.clone();
        let mut progress = move |done: u64, total: Option<u64>| {
            let mut g = progress_queue.lock();
            if let Some(item) = g.items.iter_mut().find(|i| i.id == id)
                && let State::Running { .. } = item.state
            {
                item.state = State::Running {
                    step: None,
                    done,
                    total,
                };
                g.generation += 1;
            }
        };
        let saved_queue = self.clone();
        let mut on_saved = move |file: SavedFile| {
            let mut g = saved_queue.lock();
            if let Some(item) = g.items.iter_mut().find(|i| i.id == id) {
                item.saved.push(file);
            }
            g.save_needed = true;
        };
        let result = run(
            &self.shared.paths,
            &self.shared.engine,
            &task,
            &control,
            first,
            &mut progress,
            &mut on_saved,
        );

        let mut g = self.lock();
        let now = now();
        let Some(pos) = g.items.iter().position(|i| i.id == id) else {
            return;
        };
        let stop = g.items[pos].stop_as.take();
        if stop == Some(StopAs::Remove) {
            g.items.remove(pos);
            self.changed(&mut g);
            return;
        }
        let lane = g.items[pos].lane;
        let attempts = g.items[pos].attempts;
        let state = match (result, stop) {
            (_, Some(StopAs::Pause)) => State::Paused,
            (_, Some(StopAs::Cancel)) | (Ok(None), _) => {
                let item = &mut g.items[pos];
                self.discard(item);
                State::Cancelled
            }
            (Ok(Some(done)), _) => {
                // A game with discs from several tries: report all of them.
                let saved = &g.items[pos].saved;
                if saved.is_empty() {
                    State::Done {
                        message: done.message,
                        path: done.path,
                    }
                } else {
                    State::Done {
                        message: done_message(saved),
                        path: saved.first().map(|f| f.path.clone()),
                    }
                }
            }
            (Err(e), _) => {
                let retry = classify(&e);
                match (retry_delay(&retry, attempts), retry) {
                    (Some(wait), Retry::Wait(_)) => {
                        // The whole site waits, not only this download.
                        let until = now + wait.as_secs();
                        g.cooldowns.insert(lane, until);
                        State::Waiting {
                            until,
                            reason: format!(
                                "{} asked to slow down (too many requests)",
                                lane.name()
                            ),
                        }
                    }
                    (Some(wait), _) => State::Waiting {
                        until: now + wait.as_secs(),
                        reason: first_line(&e),
                    },
                    (None, _) => State::Failed {
                        error: format!("{e:#}"),
                    },
                }
            }
        };
        g.items[pos].state = state;
        trim_history(&mut g.items);
        self.changed(&mut g);
    }
}

/// The result of a finished download.
pub struct Finished {
    pub message: String,
    pub path: Option<PathBuf>,
}

/// "Saved", or "Saved, checksum correct" when every file had a correct checksum.
fn done_message(files: &[SavedFile]) -> String {
    if !files.is_empty() && files.iter().all(|f| f.verified) {
        "Saved, checksum correct".into()
    } else {
        "Saved".into()
    }
}

/// The wait before the next try, or `None` when no new try can help.
/// `tries` counts the tries so far, the first included.
pub fn retry_delay(retry: &Retry, tries: u32) -> Option<Duration> {
    match retry {
        Retry::Wait(after) if tries < RATE_LIMIT_TRIES => Some(
            after
                .unwrap_or(Duration::from_secs(60 << (tries.max(1) - 1).min(4)))
                .clamp(Duration::from_secs(5), Duration::from_secs(30 * 60)),
        ),
        Retry::Soon if tries < NETWORK_TRIES => {
            Some(Duration::from_secs(15 * 3u64.pow(tries.max(1) - 1)))
        }
        _ => None,
    }
}

/// Run one task. `Ok(None)` when it was cancelled. A version starts at part
/// `first`; `on_saved` gets each part when it is saved.
pub fn run(
    paths: &AppPaths,
    engine: &Engine,
    task: &Task,
    control: &Control,
    first: usize,
    progress: &mut dyn FnMut(u64, Option<u64>),
    on_saved: &mut dyn FnMut(SavedFile),
) -> anyhow::Result<Option<Finished>> {
    // Read the settings now, so that a changed folder applies.
    let settings = Settings::load(&paths.settings_file).unwrap_or_default();
    match task {
        Task::Version(version) => {
            match download_parts(
                version,
                &settings,
                None,
                first,
                control,
                &mut |_, d, t| progress(d, t),
                on_saved,
            )? {
                VersionOutcome::Saved(files) => Ok(Some(Finished {
                    message: done_message(&files),
                    path: files.first().map(|f| f.path.clone()),
                })),
                VersionOutcome::Cancelled => Ok(None),
            }
        }
        Task::Torrent {
            name,
            platform,
            link,
            action,
        } => {
            let prowlarr = engine.prowlarr(&settings);
            let dir = settings.target_dir(*platform);
            let outcome = torrent::act(
                *action,
                prowlarr.as_ref(),
                link,
                name,
                None,
                &dir,
                &paths.cache_dir,
                &settings.torrent,
                &control.cancel,
                &mut |d, t| progress(d, Some(t)),
            )?;
            Ok(match outcome {
                TorrentOutcome::Saved { path, .. } => Some(Finished {
                    message: "Saved the .torrent file".into(),
                    path: Some(path),
                }),
                TorrentOutcome::Downloaded { files } => Some(Finished {
                    message: "Saved".into(),
                    path: files.first().cloned(),
                }),
                TorrentOutcome::Opened { app } => Some(Finished {
                    message: format!("Opened in {}", app.as_deref().unwrap_or("your torrent app")),
                    path: None,
                }),
                TorrentOutcome::SentToProwlarr => Some(Finished {
                    message: "Sent to Prowlarr".into(),
                    path: None,
                }),
                TorrentOutcome::Cancelled => None,
            })
        }
    }
}

/// What to do after an error.
#[derive(Debug, PartialEq, Eq)]
pub enum Retry {
    /// The site asks to wait (429, or 503 with Retry-After).
    Wait(Option<Duration>),
    /// The connection stopped or timed out: try again soon.
    Soon,
    /// A new try will fail the same way.
    No,
}

pub fn classify(error: &anyhow::Error) -> Retry {
    for cause in error.chain() {
        if let Some(e) = cause.downcast_ref::<StatusError>() {
            return match e.status {
                429 => Retry::Wait(e.retry_after),
                503 if e.retry_after.is_some() => Retry::Wait(e.retry_after),
                408 | 500 | 502 | 503 | 504 | 520..=524 => Retry::Soon,
                _ => Retry::No,
            };
        }
        if let Some(e) = cause.downcast_ref::<reqwest::Error>() {
            if let Some(status) = e.status() {
                return match status.as_u16() {
                    429 => Retry::Wait(None),
                    408 | 500 | 502 | 503 | 504 | 520..=524 => Retry::Soon,
                    _ => Retry::No,
                };
            }
            if e.is_timeout() || e.is_connect() || e.is_request() || e.is_body() {
                return Retry::Soon;
            }
        }
        if cause.downcast_ref::<Interrupted>().is_some()
            || cause.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::UnexpectedEof
                )
            })
        {
            return Retry::Soon;
        }
    }
    Retry::No
}

fn first_line(e: &anyhow::Error) -> String {
    let text = e.to_string();
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => text,
    }
}

/// Keep the newest finished items only.
fn trim_history(items: &mut Vec<Item>) {
    let finished = items.iter().filter(|i| i.state.finished()).count();
    if finished <= HISTORY {
        return;
    }
    let mut extra = finished - HISTORY;
    items.retain(|i| {
        if extra > 0 && i.state.finished() {
            extra -= 1;
            false
        } else {
            true
        }
    });
}

fn save_text(g: &Inner) -> Option<Vec<u8>> {
    #[derive(Serialize)]
    struct SavedRef<'a> {
        items: &'a [Item],
        paused: bool,
    }
    serde_json::to_vec(&SavedRef {
        items: &g.items,
        paused: g.paused,
    })
    .ok()
}

fn write_atomic(file: &Path, bytes: &[u8]) {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = file.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, file);
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_requests_waits_for_the_site() {
        let e: anyhow::Error = StatusError {
            status: 429,
            retry_after: Some(Duration::from_secs(90)),
        }
        .into();
        assert_eq!(classify(&e), Retry::Wait(Some(Duration::from_secs(90))));
        let e = e.context("could not download");
        assert_eq!(classify(&e), Retry::Wait(Some(Duration::from_secs(90))));
    }

    #[test]
    fn a_stopped_connection_tries_again_and_a_missing_file_does_not() {
        let e: anyhow::Error = Interrupted("the download stopped".into()).into();
        assert_eq!(classify(&e), Retry::Soon);
        let e: anyhow::Error = StatusError {
            status: 502,
            retry_after: None,
        }
        .into();
        assert_eq!(classify(&e), Retry::Soon);
        let e: anyhow::Error = StatusError {
            status: 404,
            retry_after: None,
        }
        .into();
        assert_eq!(classify(&e), Retry::No);
        assert_eq!(classify(&anyhow::anyhow!("no download form")), Retry::No);
    }

    /// A local site answers "429 Too Many Requests" first, then the file.
    #[test]
    fn a_site_that_asks_to_wait_gets_a_pause_and_the_download_completes() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::atomic::AtomicUsize;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let reply = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
                };
                let _ = stream.write_all(reply.as_bytes());
            }
        });

        let home = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            settings_file: home.path().join("settings.json"),
            cache_dir: home.path().join("cache"),
            data_dir: home.path().join("data"),
        };
        let settings = Settings {
            download_dir: home.path().join("downloads"),
            sort_by_platform: false,
            ..Settings::default()
        };
        settings.save(&paths.settings_file).unwrap();
        let engine = Arc::new(Engine::new(&paths, &settings));
        let queue = Queue::start(paths.clone(), engine);

        let url = format!("http://127.0.0.1:{port}/game.bin");
        let entry = crate::model::RomEntry {
            source: SourceId::InternetArchive,
            platform: Platform::UNKNOWN,
            name: "Game".into(),
            file_name: Some("game.bin".into()),
            parsed: Default::default(),
            size: None,
            hashes: Default::default(),
            page_url: url.clone(),
            fetch: Fetch::Direct { url },
            collection: None,
        };
        let task = Task::Version(Version {
            parts: vec![crate::group::Part {
                disc: None,
                mirrors: vec![entry],
            }],
        });
        queue.add("Game".into(), task.clone()).unwrap();
        assert_eq!(queue.add("Game".into(), task), Err(AddError::AlreadyQueued));

        let start = std::time::Instant::now();
        let mut waited = false;
        let mut paused_site = false;
        loop {
            let snap = queue.snapshot();
            match &snap.items[0].state {
                State::Waiting { .. } => {
                    waited = true;
                    paused_site |= snap
                        .cooldown(Lane::Site(SourceId::InternetArchive))
                        .is_some();
                }
                State::Done { path, .. } => {
                    let path = path.as_ref().unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), b"hello");
                    break;
                }
                State::Failed { error } => panic!("the download failed: {error}"),
                _ => {}
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the queue did not finish: {:?}, {} requests",
                snap.items[0].state,
                hits.load(Ordering::SeqCst)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(waited, "the queue did not wait after 429");
        assert!(paused_site, "the site did not get a pause after 429");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        // The queue is saved.
        std::thread::sleep(Duration::from_millis(1500));
        let saved = std::fs::read_to_string(paths.data_dir.join("queue.json")).unwrap();
        assert!(saved.contains("\"Done\""), "{saved}");
    }

    #[test]
    fn keeps_the_newest_finished_items() {
        let item = |id: u64, state: State| Item {
            id,
            title: String::new(),
            lane: Lane::Torrent,
            task: Task::Torrent {
                name: String::new(),
                platform: Platform::UNKNOWN,
                link: TorrentLink::default(),
                action: TorrentAction::File,
            },
            state,
            attempts: 0,
            saved: Vec::new(),
            control: Arc::default(),
            stop_as: None,
        };
        let mut items: Vec<Item> = (0..HISTORY as u64 + 5)
            .map(|id| item(id, State::Cancelled))
            .collect();
        items.insert(0, item(999, State::Queued));
        trim_history(&mut items);
        assert_eq!(items.len(), HISTORY + 1);
        assert_eq!(items[0].id, 999);
        assert_eq!(items[1].id, 5);
    }
}
