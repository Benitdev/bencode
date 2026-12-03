//! MonoCode `ProjectBackgroundDialog` with `locked`, as a Bot's rail menu
//! opens it: only the image is the user's choice, shown behind the Bot's
//! chat under the Haze at the default dimming (`app/bot_background.rs`).

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::overlays::Dialog;
use bencode_ui::theme::ActiveTheme;
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, prelude::*, rgb};

use crate::app::BenCodeApp;
use crate::ui::app_callback::app_callback;
use crate::ui::appearance::CHAT_BACKGROUND_OPACITY_DEFAULT;
use crate::ui::scale::px;
use crate::ui::spinner::loading_icon;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

impl BenCodeApp {
    /// Full-window: in `BenCodeApp::render`'s `dialogs` list.
    pub(crate) fn render_bot_background_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let id = self.bot_backgrounds.dialog.clone()?;
        let bot = self.bot(&id)?;
        let name = bot.display_name();
        let has_image = bot.background.is_some();
        let busy = self.bot_backgrounds.busy;
        let fg = cx.theme().colors.fg;
        let red_400: gpui::Hsla = rgb(crate::ui::tokens::RED_400).into();
        let radius = px(12.0);

        // `overflow-hidden rounded-xl border border-content/10
        // bg-background-base`, `h-40`.
        let preview = div()
            .relative()
            .h(px(160.0))
            .w_full()
            .overflow_hidden()
            .rounded(radius)
            .border_1()
            .border_color(fg.fill(Fill::Strong))
            .bg(cx.theme().colors.bg)
            .map(|el| match self.bot_background_image(&id) {
                Some(image) => el.child(crate::ui::chat_background::artwork(
                    image,
                    CHAT_BACKGROUND_OPACITY_DEFAULT,
                    radius,
                    true,
                    true,
                )),
                None if has_image => el,
                None => el
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(Text::Base.px())
                    .text_color(fg.ink(Ink::Muted))
                    .child("No background selected"),
            });

        let choose_id = id.clone();
        let choose_button = Button::new(
            "bot-background-choose",
            if has_image {
                "Change image"
            } else {
                "Choose image"
            },
        )
        .variant(ButtonVariant::Outline)
        .full_width()
        .loading_with(busy, loading_icon)
        .on_click(cx.listener(move |this, _, _, cx| this.choose_bot_background(&choose_id, cx)));

        let mut body = div()
            .p_4()
            .child(preview)
            .child(div().mt_2().child(choose_button))
            .child(
                div()
                    .mt(px(6.0))
                    .text_size(Text::Sm.px())
                    .text_color(fg.ink(Ink::Muted))
                    .child(format!(
                        "Shown behind {name}'s chat, dimmed with the Haze effect."
                    )),
            )
            .children(self.bot_backgrounds.error.clone().map(|error| {
                div()
                    .mt(px(6.0))
                    .text_size(Text::Base.px())
                    .text_color(red_400)
                    .child(error)
            }));
        if has_image {
            let remove_id = id.clone();
            body = body.child(
                div().mt_5().child(
                    Button::new("bot-background-remove", "Remove background image")
                        .variant(ButtonVariant::Danger)
                        .full_width()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_bot_background(&remove_id, cx)
                        })),
                ),
            );
        }

        let close = app_callback(cx, |this, cx| this.close_bot_background(cx));
        Some(
            Dialog::new("bot-background", "Background Image", close)
                .detail(format!("Choose a background image for {name}"))
                .child(body)
                .action(|close| {
                    Button::new("bot-background-done", "Done")
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, window, cx| close(window, cx))
                })
                .into_any_element(),
        )
    }
}
