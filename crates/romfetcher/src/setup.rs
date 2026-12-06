//! The "Torrent settings" popup: turn torrent search on or off, follow the
//! setup (each step with its state, a progress bar for the downloads, and
//! each torrent site), and check the torrent sites.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::progress::Progress;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, Theme, h_flex, v_flex};
use romfetcher_core::SourceId;
use romfetcher_core::managed::{SetupEvent, SiteState, Step};

use crate::MainView;

#[derive(Clone)]
pub enum StepStatus {
    Waiting,
    Running(String),
    Done(String),
    /// Not done, but the setup continues.
    Skipped(String),
    Failed(String),
}

pub struct SetupState {
    steps: Vec<(Step, StepStatus)>,
    /// The download that runs now: step, bytes received, total bytes.
    bytes: Option<(Step, u64, Option<u64>)>,
    sites: Vec<(String, SiteState)>,
    /// The result. It is empty while the setup runs.
    outcome: Option<Result<String, String>>,
}

pub type SharedSetup = Arc<Mutex<SetupState>>;

impl SetupState {
    pub fn new() -> Self {
        SetupState {
            steps: Step::ALL
                .iter()
                .map(|s| (*s, StepStatus::Waiting))
                .collect(),
            bytes: None,
            sites: Vec::new(),
            outcome: None,
        }
    }

    /// A state for a site check, which has only the sites step.
    pub fn sites_only() -> Self {
        SetupState {
            steps: vec![(Step::Sites, StepStatus::Waiting)],
            ..Self::new()
        }
    }

    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }

    fn set(&mut self, step: Step, status: StepStatus) {
        if let Some(entry) = self.steps.iter_mut().find(|(s, _)| *s == step) {
            entry.1 = status;
        }
    }

    pub fn apply(&mut self, event: SetupEvent) {
        match event {
            SetupEvent::Begin { step, text } => {
                self.bytes = None;
                self.set(step, StepStatus::Running(text));
            }
            SetupEvent::Bytes { step, done, total } => self.bytes = Some((step, done, total)),
            SetupEvent::End { step, ok, text } => {
                self.bytes = None;
                self.set(
                    step,
                    if ok {
                        StepStatus::Done(text)
                    } else {
                        StepStatus::Skipped(text)
                    },
                );
            }
            SetupEvent::Site { name, state } => {
                match self.sites.iter_mut().find(|(n, _)| *n == name) {
                    Some(entry) => entry.1 = state,
                    None => self.sites.push((name, state)),
                }
            }
        }
    }

    /// Save the result. When the setup failed, the step that ran gets the
    /// error.
    pub fn finish(&mut self, outcome: Result<String, String>) {
        if let Err(e) = &outcome {
            for (_, status) in &mut self.steps {
                if matches!(status, StepStatus::Running(_)) {
                    *status = StepStatus::Failed(e.clone());
                }
            }
        }
        self.bytes = None;
        self.outcome = Some(outcome);
    }
}

/// The content of the "Torrent settings" popup: turn torrent search on or
/// off, see the setup while it runs, and check the sites.
pub struct TorrentPanel {
    main: WeakEntity<MainView>,
    _poll: Task<()>,
}

impl TorrentPanel {
    pub fn new(main: WeakEntity<MainView>, cx: &mut Context<Self>) -> Self {
        // The setup runs on another thread: redraw a few times each second.
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        TorrentPanel { main, _poll: poll }
    }
}

impl Render for TorrentPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let Some(main) = self.main.upgrade() else {
            return div().into_any_element();
        };
        let (setup, sites_check, installed, enabled, managed) = {
            let m = main.read(cx);
            (
                m.setup.clone(),
                m.sites_check.clone(),
                m.settings.prowlarr.configured(),
                m.settings.source_enabled(SourceId::Prowlarr),
                m.settings.prowlarr.managed,
            )
        };
        let running = setup.as_ref().is_some_and(|s| s.lock().unwrap().running());
        let on = installed && enabled && !running;

        let (state, color) = if running {
            ("Setting up torrent search\u{2026}", theme.foreground)
        } else if on {
            ("Torrent search is on.", theme.success)
        } else {
            ("Torrent search is off.", theme.foreground)
        };
        let mut actions = h_flex().gap_2();
        if on {
            let m = main.clone();
            actions = actions
                .child(
                    Button::new("torrents-off")
                        .label("Turn off")
                        .small()
                        .outline()
                        .on_click(move |_, _, cx| {
                            m.update(cx, |m, cx| m.set_torrents_enabled(false, cx))
                        }),
                )
                .child({
                    let m = main.clone();
                    Button::new("torrents-sites")
                        .label("Manage sites")
                        .small()
                        .ghost()
                        .on_click(move |_, _, cx| m.update(cx, |m, cx| m.open_prowlarr(cx)))
                });
        } else if !running {
            let m = main.clone();
            actions = actions.child(
                Button::new("torrents-on")
                    .label("Turn on")
                    .small()
                    .primary()
                    .on_click(move |_, _, cx| m.update(cx, |m, cx| m.turn_on_torrents(cx))),
            );
        }

        // The setup of this session. When torrent search is on, the last
        // site check replaces it.
        let shown = if on && !running {
            sites_check.clone().or(setup.clone())
        } else {
            setup.clone()
        };
        let steps = shown.as_ref().map(|s| {
            let st = s.lock().unwrap();
            let mut steps = render_steps(&st, &theme);
            if let Some(outcome) = &st.outcome {
                let (text, color) = match outcome {
                    Ok(t) => (t.clone(), theme.success),
                    Err(e) => (format!("Failed: {e}"), theme.danger),
                };
                if !text.is_empty() {
                    steps = steps.child(div().text_sm().text_color(color).child(text));
                }
            }
            div()
                .id("setup-steps")
                .max_h(px(380.))
                .overflow_y_scrollbar()
                .child(div().pt_2().child(steps))
        });

        // Site checks: only for the Prowlarr that ROMFetcher runs.
        let checking = sites_check
            .as_ref()
            .is_some_and(|s| s.lock().unwrap().running());
        let sites_row =
            (on && managed).then(|| {
                let m = main.clone();
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(div().flex_1().min_w_0().text_sm().text_color(muted).child(
                        if checking {
                            "Checking the sites\u{2026}"
                        } else {
                            "ROMFetcher checks the sites each day. It adds new public sites \
                             with console and PC games, and turns off sites that do not answer."
                        },
                    ))
                    .child(
                        Button::new("check-sites")
                            .label("Check now")
                            .small()
                            .outline()
                            .disabled(checking)
                            .on_click(move |_, _, cx| m.update(cx, |m, cx| m.check_sites(cx))),
                    )
            });

        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(muted).child(
                "Torrent results come from public torrent sites. At its first start, ROMFetcher \
                 installs Prowlarr and FlareSolverr in its own folder. FlareSolverr also \
                 passes the human check of Vimm's Lair. They run only while ROMFetcher is open.",
            ))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child(state),
                    )
                    .child(actions),
            )
            .children(sites_row)
            .when(running, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("You can close this. The setup continues."),
                )
            })
            .children(steps)
            .into_any_element()
    }
}

const MB: f64 = 1_000_000.0;

fn render_steps(st: &SetupState, theme: &Theme) -> Div {
    let muted = theme.muted_foreground;
    let mut list = v_flex().flex_none().gap_4();
    for (i, (step, status)) in st.steps.iter().enumerate() {
        let (icon, detail, color) = match status {
            StepStatus::Waiting => (
                Icon::new(IconName::Minus)
                    .small()
                    .text_color(muted)
                    .into_any_element(),
                String::new(),
                muted,
            ),
            StepStatus::Running(t) => (
                Spinner::new()
                    .small()
                    .color(theme.primary)
                    .into_any_element(),
                t.clone(),
                muted,
            ),
            StepStatus::Done(t) => (
                Icon::new(IconName::CircleCheck)
                    .small()
                    .text_color(theme.success)
                    .into_any_element(),
                t.clone(),
                muted,
            ),
            StepStatus::Skipped(t) => (
                Icon::new(IconName::TriangleAlert)
                    .small()
                    .text_color(theme.warning)
                    .into_any_element(),
                t.clone(),
                muted,
            ),
            StepStatus::Failed(t) => (
                Icon::new(IconName::CircleX)
                    .small()
                    .text_color(theme.danger)
                    .into_any_element(),
                t.clone(),
                theme.danger,
            ),
        };
        let waiting = matches!(status, StepStatus::Waiting);
        let mut block = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(18.)).flex().justify_center().child(icon))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .when(waiting, |el| el.text_color(muted))
                            .child(step.title()),
                    ),
            )
            .when(!detail.is_empty(), |el| {
                el.child(div().pl(px(26.)).text_sm().text_color(color).child(detail))
            });

        if let Some((s, done, total)) = st.bytes
            && s == *step
        {
            let text = match total {
                Some(t) if t > 0 => {
                    format!("{:.0} of {:.0} MB", done as f64 / MB, t as f64 / MB)
                }
                _ => format!("{:.0} MB", done as f64 / MB),
            };
            let value = total
                .filter(|t| *t > 0)
                .map(|t| (done as f64 * 100.0 / t as f64) as f32);
            block = block.child(
                v_flex()
                    .pl(px(26.))
                    .gap_1()
                    .child(
                        Progress::new(("bar", i))
                            .value(value.unwrap_or(0.0))
                            .loading(value.is_none()),
                    )
                    .child(div().text_xs().text_color(muted).child(text)),
            );
        }

        if *step == Step::Sites && !st.sites.is_empty() {
            let mut sites = v_flex().pl(px(26.)).pt_1().gap_1p5();
            for (name, state) in &st.sites {
                let (icon, text, color) = match state {
                    SiteState::Checking {
                        address,
                        attempt,
                        of,
                    } => (
                        Spinner::new().xsmall().color(muted).into_any_element(),
                        if *of > 1 {
                            format!("testing {address} (address {attempt} of {of})")
                        } else {
                            format!("testing {address}")
                        },
                        muted,
                    ),
                    SiteState::Added => (
                        Icon::new(IconName::Check)
                            .xsmall()
                            .text_color(theme.success)
                            .into_any_element(),
                        "added".to_string(),
                        muted,
                    ),
                    SiteState::Working => (
                        Icon::new(IconName::Check)
                            .xsmall()
                            .text_color(theme.success)
                            .into_any_element(),
                        "works".to_string(),
                        muted,
                    ),
                    SiteState::TurnedOn => (
                        Icon::new(IconName::Check)
                            .xsmall()
                            .text_color(theme.success)
                            .into_any_element(),
                        "works again, turned on".to_string(),
                        muted,
                    ),
                    SiteState::TurnedOff { reason } => (
                        Icon::new(IconName::TriangleAlert)
                            .xsmall()
                            .text_color(theme.warning)
                            .into_any_element(),
                        format!("turned off. {reason}"),
                        muted,
                    ),
                    SiteState::Failed { reason } => (
                        Icon::new(IconName::CircleX)
                            .xsmall()
                            .text_color(theme.danger)
                            .into_any_element(),
                        format!("not added. {reason}"),
                        theme.danger,
                    ),
                };
                sites = sites.child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .text_sm()
                        .child(
                            div()
                                .w(px(14.))
                                .pt(px(3.))
                                .flex()
                                .justify_center()
                                .child(icon),
                        )
                        .child(div().w(px(150.)).flex_none().child(name.clone()))
                        .child(div().flex_1().min_w_0().text_color(color).child(text)),
                );
            }
            block = block.child(sites);
        }
        list = list.child(block);
    }

    list
}
