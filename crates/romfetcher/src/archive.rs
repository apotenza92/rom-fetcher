//! The archive.org sign-in popup on the ROM & ISO tab. Some archive.org
//! sets let only signed-in users download.

use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use romfetcher_core::sources::archive_login;

use crate::MainView;

pub struct ArchivePanel {
    main: WeakEntity<MainView>,
    email: Entity<InputState>,
    password: Entity<InputState>,
    busy: bool,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl ArchivePanel {
    pub fn new(main: WeakEntity<MainView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let email = cx.new(|cx| InputState::new(window, cx).placeholder("Email"));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });
        // The Enter key in either field signs in.
        let subscriptions = [&email, &password]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.sign_in(window, cx);
                    }
                })
            })
            .collect();
        email.update(cx, |e, cx| e.focus(window, cx));
        Self {
            main,
            email,
            password,
            busy: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let email = self.email.read(cx).value().to_string();
        let password = self.password.read(cx).value().to_string();
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { archive_login::sign_in(&email, &password) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.password.update(cx, |p, cx| p.clean(window, cx));
                        this.changed(cx);
                    }
                    Err(e) => this.error = Some(format!("{e:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        match archive_login::sign_out() {
            Ok(()) => self.changed(cx),
            Err(e) => self.error = Some(format!("{e:#}").into()),
        }
        cx.notify();
    }

    /// The results show other download buttons now: search again.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.main
            .update(cx, |main, cx| main.archive_login_changed(cx))
            .ok();
    }
}

impl Render for ArchivePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let error = self
            .error
            .clone()
            .map(|e| div().text_sm().text_color(theme.danger).child(e));
        if let Some(login) = archive_login::current() {
            return v_flex()
                .gap_3()
                .child(div().child(format!("Signed in to archive.org as {}.", login.user)))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("The archive.org sets that need an account download directly."),
                )
                .children(error)
                .child(
                    h_flex().justify_end().child(
                        Button::new("archive-sign-out")
                            .label("Sign out")
                            .small()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
                    ),
                );
        }
        v_flex()
            .gap_3()
            .child(div().text_sm().child(
                "Some archive.org sets, for example PlayStation (Europe), Saturn and Dreamcast, \
                 need a free archive.org account. Sign in to download them directly.",
            ))
            .child(Input::new(&self.email).disabled(self.busy))
            .child(Input::new(&self.password).mask_toggle().disabled(self.busy))
            .children(error)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("archive-sign-up")
                            .label("Make an account")
                            .small()
                            .ghost()
                            .on_click(|_, _, cx| cx.open_url(archive_login::SIGN_UP_URL)),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("archive-sign-in")
                            .label("Sign in")
                            .small()
                            .primary()
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.sign_in(window, cx))),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("ROMFetcher keeps only the sign-in cookie, not your password."),
            )
    }
}
