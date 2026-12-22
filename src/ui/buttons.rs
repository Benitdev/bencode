//! Shared tooltips and copy buttons.

use std::rc::Rc;
use std::time::Duration;

use bencode_ui::buttons::{Button, ButtonVariant, IconButton};
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ControlSize, IconSize};
use gpui::{
    App, ClickEvent, ClipboardItem, Div, ElementId, Hsla, IntoElement, MouseButton, SharedString,
    Stateful, Window, div, prelude::*,
};

use crate::ui::scale::px;

/// `button` with `tip` on hover; `id` names the box and must be unique
/// beside the button's own.
pub fn with_tooltip(
    id: impl Into<ElementId>,
    tip: impl Into<SharedString>,
    button: impl IntoElement,
) -> Stateful<Div> {
    let tip = tip.into();
    div()
        .id(id)
        .flex_none()
        .tooltip(Tooltip::text(tip))
        .child(button)
}

/// How a copy button is drawn. Kit's `Clipboard` only offers its own ghost
/// button, so BenCode keeps each site's look and runs the same copy flow.
#[derive(Clone)]
pub enum CopyLook {
    /// A bare icon in a rounded square (the transcript's, code fences',
    /// floating chat's). `side: None` pads the icon by 4px instead.
    Quiet {
        side: Option<f32>,
        icon: IconSize,
        ink: Hsla,
        /// The icon's ink while the button is hovered.
        hover_ink: Option<Hsla>,
        hover_bg: Hsla,
        /// The check's ink after a copy.
        check: Hsla,
    },
    /// bencode-ui's `IconButton`.
    Icon(ControlSize, ButtonVariant),
    /// bencode-ui's labelled `Button`; `copied` replaces the label after a
    /// copy.
    Labeled {
        size: Option<ControlSize>,
        variant: Option<ButtonVariant>,
        copied: Option<SharedString>,
    },
}

type CopyText = Rc<dyn Fn(&mut Window, &mut App) -> Option<String>>;
type OnCopied = Rc<dyn Fn(&mut Window, &mut App)>;

/// Copies on click and shows a check for `shown_for` (forever, while the
/// button stays on screen, when `None`). Writes nothing when the text is
/// gone by the time of the click.
#[derive(IntoElement)]
pub struct CopyButton {
    id: ElementId,
    label: SharedString,
    look: CopyLook,
    text: CopyText,
    shown_for: Option<Duration>,
    on_copied: Option<OnCopied>,
}

/// MonoCode's two seconds.
const COPIED_FOR: Duration = Duration::from_secs(2);

impl CopyButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, look: CopyLook) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            look,
            text: Rc::new(|_, _| None),
            shown_for: Some(COPIED_FOR),
            on_copied: None,
        }
    }

    pub fn value(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.text = Rc::new(move |_, _| Some(text.clone()));
        self
    }

    pub fn value_fn(
        mut self,
        text: impl Fn(&mut Window, &mut App) -> Option<String> + 'static,
    ) -> Self {
        self.text = Rc::new(text);
        self
    }

    pub fn shown_for(mut self, shown_for: Option<Duration>) -> Self {
        self.shown_for = shown_for;
        self
    }

    pub fn on_copied(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_copied = Some(Rc::new(handler));
        self
    }

    /// Plays the copy cue, as every copy in the transcript does.
    pub fn with_sound(self, app: &gpui::Entity<crate::app::BenCodeApp>) -> Self {
        let app = app.downgrade();
        self.on_copied(move |_, cx| {
            if let Some(app) = app.upgrade() {
                app.read(cx).play_cue(crate::sounds::Cue::Copy);
            }
        })
    }
}

#[derive(Default)]
struct CopyState {
    copied: bool,
    generation: u64,
}

impl RenderOnce for CopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| CopyState::default());
        let shown_for = self.shown_for;
        let copied = state.read(cx).copied;
        let click = {
            let (text, on_copied) = (self.text.clone(), self.on_copied.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                let Some(text) = text(window, cx) else {
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                let generation = state.update(cx, |copy, cx| {
                    copy.copied = true;
                    copy.generation = copy.generation.wrapping_add(1);
                    cx.notify();
                    copy.generation
                });
                if let Some(shown) = shown_for {
                    let weak = state.downgrade();
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(shown).await;
                        let _ = weak.update(cx, |copy, cx| {
                            if copy.generation == generation {
                                copy.copied = false;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                if let Some(on_copied) = &on_copied {
                    on_copied(window, cx);
                }
            }
        };
        let tip = if copied {
            SharedString::from("Copied")
        } else {
            self.label.clone()
        };
        let icon = if copied {
            IconName::Check
        } else {
            IconName::Copy
        };
        match self.look {
            CopyLook::Quiet {
                side,
                icon: size,
                ink,
                hover_ink,
                hover_bg,
                check,
            } => {
                let group = SharedString::from(format!("copy-{:?}", self.id));
                div()
                    .id(self.id)
                    .group(group.clone())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .map(|el| match side {
                        Some(side) => el.size(px(side)),
                        None => el.p_1(),
                    })
                    .rounded(px(6.0))
                    .cursor_pointer()
                    // A drag that starts on the button selects no text.
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        bencode_ui::selection::claim_press(cx);
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(Tooltip::text(tip))
                    .on_click(click)
                    .child(
                        Icon::new(icon)
                            .size(size)
                            .color(if copied { check } else { ink })
                            .when_some(hover_ink, |icon, ink| icon.group_hover_color(group, ink)),
                    )
                    .into_any_element()
            }
            CopyLook::Icon(size, variant) => IconButton::new(self.id, icon)
                .size(size)
                .variant(variant)
                .tooltip(tip)
                .on_click(click)
                .into_any_element(),
            CopyLook::Labeled {
                size,
                variant,
                copied: copied_label,
            } => {
                let label = match copied_label {
                    Some(done) if copied => done,
                    _ => self.label,
                };
                Button::new(self.id, label)
                    .icon(icon)
                    .when_some(size, |b, size| b.size(size))
                    .when_some(variant, |b, variant| b.variant(variant))
                    .on_click(click)
                    .into_any_element()
            }
        }
    }
}

/// An icon-only copy button in bencode-ui's small ghost style.
pub fn copy_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> CopyButton {
    CopyButton::new(
        id,
        label,
        CopyLook::Icon(ControlSize::Sm, ButtonVariant::Ghost),
    )
}

/// Defer joining a transcript or cloning a document until the click.
pub fn copy_on_demand(
    button: CopyButton,
    cx: &gpui::Context<crate::app::BenCodeApp>,
    text: impl Fn(&crate::app::BenCodeApp) -> Option<String> + 'static,
) -> CopyButton {
    let app = cx.entity().downgrade();
    button
        .with_sound(&cx.entity())
        .value_fn(move |_, cx| app.upgrade().and_then(|app| text(app.read(cx))))
}
