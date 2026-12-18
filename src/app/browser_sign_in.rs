//! A site's HTTP sign-in in a browser tab (`browser/auth.rs`; a dev server
//! behind a password showed a white page): the dialog's state, and its
//! answer handed to the page. The password stays in its field until sent,
//! then the field is emptied; WebKit keeps it for the session, BenCode
//! writes it nowhere. Drawn by `ui/browser_sign_in.rs`.

use gpui::component::input::{InputEvent, InputState};
use gpui::{AppContext as _, Context, Entity, Focusable as _, Subscription, Window};

use super::BenCodeApp;
use crate::browser::page::SignIn;

pub struct BrowserSignIn {
    pub tab: u64,
    pub asked: SignIn,
    pub user: Entity<InputState>,
    pub password: Entity<InputState>,
    /// Asked by other tabs while this one was open.
    queued: Vec<(u64, SignIn)>,
    _subscriptions: Vec<Subscription>,
}

impl BenCodeApp {
    /// A tab's site asks for a sign-in: the dialog opens, or the one open
    /// for the same tab asks again (a refused password keeps the name).
    pub(crate) fn ask_browser_sign_in(
        &mut self,
        tab: u64,
        asked: SignIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.browser.sign_in.as_mut()
            && open.tab != tab
            && self.browser.tabs.contains_key(&open.tab)
        {
            open.queued.push((tab, asked));
            return;
        }
        // Never carry password visibility, selection or undo history across challenges.
        let previous = self.browser.sign_in.take();
        let retry = previous.as_ref().is_some_and(|open| open.tab == tab);
        let name = previous
            .as_ref()
            .filter(|_| retry)
            .map(|open| open.user.read(cx).value())
            .unwrap_or_default();
        let queued = previous.map(|open| open.queued).unwrap_or_default();
        let user = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("User name")
                .default_value(name)
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Password")
        });
        let initial = if retry {
            password.read(cx).focus_handle(cx)
        } else {
            user.read(cx).focus_handle(cx)
        };
        let to_password = password.read(cx).focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe(&user, move |_: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    crate::ui::composer::focus_later(to_password.clone(), cx);
                }
            }),
            cx.subscribe_in(
                &password,
                window,
                |this: &mut Self, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.answer_browser_sign_in(true, window, cx);
                    }
                },
            ),
        ];
        crate::ui::composer::focus_later(initial, cx);
        self.browser.sign_in = Some(BrowserSignIn {
            tab,
            asked,
            user,
            password,
            queued,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    /// Sends what was typed (`send`), or goes on without signing in.
    pub(crate) fn answer_browser_sign_in(
        &mut self,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut open) = self.browser.sign_in.take() else {
            return;
        };
        let user = open.user.read(cx).value();
        let password = open.password.read(cx).value();
        open.password
            .update(cx, |input, cx| input.set_value("", window, cx));
        let tab = open.tab;
        if open.queued.is_empty() {
            self.refocus_prompt(cx);
        } else {
            let (next, asked) = open.queued.remove(0);
            self.ask_browser_sign_in(next, asked, window, cx);
            if let Some(next) = self.browser.sign_in.as_mut() {
                next.queued = open.queued;
            }
        }
        match self.browser_page(tab) {
            Some(page) => page.sign_in(send.then_some((user.as_str(), password.as_str()))),
            None => log::debug!("browser: sign-in answered after its tab closed"),
        }
        cx.notify();
    }
}
