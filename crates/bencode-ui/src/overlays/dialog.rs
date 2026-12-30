use std::rc::Rc;

use gpui::{
    Animation, AnimationExt, AnyElement, App, ElementId, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, anchored, div, point, prelude::*, px,
};
use smallvec::SmallVec;

use crate::{
    buttons::{ButtonVariant, IconButton},
    forms::{Enter, Run},
    i18n, motion,
    primitives::{FocusScope, IconName, frost, give_back, raise, take_focus},
    theme::{ActiveTheme, Elevation, Radius, TextSize},
};

/// A dialog's way out: it hands focus back, then runs the owner's close.
pub type Close = Rc<dyn Fn(&mut Window, &mut App)>;

/// The key context of a dialog's content.
const CONTEXT: &str = "BenCodeDialog";

/// Whether a dialog has the keyboard. Escape is its own then, or its open
/// list's, before that of anything it covers.
pub fn dialog_has_keyboard(window: &Window) -> bool {
    (window.context_stack().iter()).any(|context| context.contains(CONTEXT))
}

type Action = Box<dyn FnOnce(Close) -> AnyElement>;
type OnEnter = Box<dyn FnOnce(Close) -> Run>;

/// A card over a scrim: a title, a line of detail, the owner's content and a row of actions. Escape closes it, Tab stays inside, and focus returns on every close.
#[derive(IntoElement)]
pub struct Dialog {
    id: ElementId,
    title: SharedString,
    detail: Option<SharedString>,
    body: SmallVec<[AnyElement; 2]>,
    actions: SmallVec<[Action; 2]>,
    enter: Option<OnEnter>,
    scrim_closes: bool,
    fullscreen: bool,
    first: Option<FocusHandle>,
    on_close: Run,
}

impl Dialog {
    /// Render it while open; `on_close` runs on Escape, a press on the scrim, or the close button.
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            detail: None,
            body: SmallVec::new(),
            actions: SmallVec::new(),
            enter: None,
            scrim_closes: true,
            fullscreen: false,
            first: None,
            on_close: Rc::new(on_close),
        }
    }

    pub fn detail(mut self, text: impl Into<SharedString>) -> Self {
        self.detail = Some(text.into());
        self
    }

    /// A button in the row at the bottom, right-aligned in the order given. `build` gets the dialog's close; a button that closes calls it.
    pub fn action<E: IntoElement>(mut self, build: impl FnOnce(Close) -> E + 'static) -> Self {
        self.actions
            .push(Box::new(move |close| build(close).into_any_element()));
        self
    }

    /// Runs on an unmodified Enter while the `focus_first` field holds focus; `build` gets the dialog's close. The field's key binding fires on key-down, so an Enter an IME takes never reaches it.
    pub(crate) fn on_enter(mut self, build: impl FnOnce(Close) -> Run + 'static) -> Self {
        self.enter = Some(Box::new(build));
        self
    }

    /// A press on the scrim leaves it open: for a decision a stray click
    /// must not make (the first click that brings the window forward).
    pub fn keep_on_scrim(mut self) -> Self {
        self.scrim_closes = false;
        self
    }

    /// Where focus goes when it opens.
    pub fn focus_first(mut self, handle: FocusHandle) -> Self {
        self.first = Some(handle);
        self
    }
}

impl ParentElement for Dialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements);
    }
}

impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let takeover = take_focus((self.id.clone(), "takeover"), window, cx);
        let focus = takeover.read(cx).focus.clone();
        if let Some(first) = &self.first
            && focus.is_focused(window)
        {
            window.focus(first, cx);
        }
        let close: Run = {
            let (id, on_close) = (self.id.clone(), self.on_close);
            Rc::new(move |window, cx| {
                log::info!("dialog {id:?}: closed");
                give_back(&takeover, window, cx);
                on_close(window, cx)
            })
        };
        let theme = cx.theme();
        let colors = &theme.colors;
        let (title, description) = (self.title.clone(), self.detail.clone());
        let heading = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                gpui::base::DialogTitle::new()
                    .child(self.title)
                    .line_height(window.text_style().line_height)
                    .text_size(theme.text_size(TextSize::Lg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.fg),
            )
            .when_some(self.detail, |heading, detail| {
                heading.child(
                    gpui::base::DialogDescription::new()
                        .child(detail)
                        .line_height(window.text_style().line_height)
                        .text_size(theme.text_size(TextSize::Sm))
                        .text_color(colors.fg_muted),
                )
            });
        let buttons: Vec<AnyElement> = self
            .actions
            .into_iter()
            .map(|build| build(close.clone()))
            .collect();
        let actions = (!buttons.is_empty()).then(|| {
            div()
                .flex_none()
                .flex()
                .justify_end()
                .gap_2()
                .children(buttons)
        });
        let enter = self.enter.map(|build| {
            let field = self
                .first
                .clone()
                .expect("a dialog that takes Enter names its field with focus_first");
            (field, build(close.clone()))
        });
        let (escape, dismiss, button) = (close.clone(), close.clone(), close);
        let fullscreen = self.fullscreen;
        let card = if fullscreen {
            div()
                .id(self.id.clone())
                .role(Role::Dialog)
                .aria_label(title.clone())
                .when_some(description.clone(), |card, text| {
                    card.aria_description(text)
                })
                .flex()
                .flex_col()
                .size_full()
                .bg(colors.bg)
                .child(
                    gpui::component::h_flex()
                        .justify_between()
                        .gap_4()
                        .px_6()
                        .py_4()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(heading)
                        .child(
                            IconButton::new((self.id.clone(), "close"), IconName::X)
                                .variant(ButtonVariant::Ghost)
                                .tooltip(i18n::text(cx, "dialog.close", &[]))
                                .on_click(move |_, window, cx| button(window, cx)),
                        ),
                )
                .child(
                    div()
                        .id((self.id.clone(), "body"))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_6()
                        .children(self.body),
                )
                .children(actions.map(|row| {
                    div()
                        .px_6()
                        .py_4()
                        .border_t_1()
                        .border_color(colors.border)
                        .child(row)
                }))
        } else {
            let margin = theme.titlebar_height().to_pixels(window.rem_size());
            let radius = theme.radius(Radius::Xl).to_pixels(window.rem_size());
            let body = (!self.body.is_empty()).then(|| {
                div()
                    .id((self.id.clone(), "body"))
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(gpui::component::v_flex().gap_5().children(self.body))
            });
            div()
                .id(self.id.clone())
                .occlude()
                .flex()
                .flex_col()
                .gap_5()
                .w(theme.dialog_width())
                .max_h(window.viewport_size().height - margin * 2.0)
                .p_6()
                .rounded(radius)
                .border_1()
                .border_color(colors.border)
                .shadow(theme.elevation(Elevation::Modal))
                .child(frost::dialog(radius - px(1.0), colors.overlay, cx))
                .child(heading)
                .children(body)
                .children(actions)
        };
        let arrive =
            Animation::new(motion::duration(motion::BASE, cx)).with_easing(motion::ease_out_cubic);
        let card = if fullscreen {
            card.with_animation((self.id.clone(), "in"), arrive, |card, t| {
                card.opacity(t).top(motion::NUDGE * 4.0 * (1.0 - t))
            })
            .into_any_element()
        } else {
            // Padding grows the box the scrim centers.
            gpui::base::DialogPopup::new()
                .child(card)
                .with_animation((self.id.clone(), "in"), arrive, |card, t| {
                    card.opacity(t).pt(motion::NUDGE * (1.0 - t))
                })
                .into_any_element()
        };
        let layer = div()
            .key_context(CONTEXT)
            .when(fullscreen, |layer| layer.size_full())
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    escape(window, cx);
                }
            })
            .when_some(enter, |layer, (field, enter)| {
                layer.capture_action(move |_: &Enter, window, cx| {
                    cx.stop_propagation();
                    if field.is_focused(window) {
                        enter(window, cx);
                    }
                })
            })
            .child(
                FocusScope::new(&focus)
                    .trap()
                    .when(fullscreen, |scope| scope.size_full())
                    .child(card),
            );
        if fullscreen {
            let viewport = window.viewport_size();
            let top = cx.theme().titlebar_height().to_pixels(window.rem_size());
            return raise(
                (self.id.clone(), "raised"),
                anchored().position(point(Pixels::ZERO, top)).child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height - top)
                        .occlude()
                        .child(layer),
                ),
            )
            .with_priority(1)
            .into_any_element();
        }
        let scrim = gpui::base::DialogBackdrop::new()
            .size_full()
            .bg(cx.theme().colors.backdrop)
            .with_animation(
                (self.id.clone(), "scrim"),
                Animation::new(motion::duration(motion::BASE, cx))
                    .with_easing(motion::ease_out_cubic),
                |scrim, t| scrim.opacity(t),
            );
        // Occluding, so the page under it neither scrolls nor lights up. That
        // hides Kit's own listener for a press outside, a layer below.
        let closes = self.scrim_closes;
        let cancel = dismiss.clone();
        let scrim = div()
            .size_full()
            .occlude()
            .on_any_mouse_down(move |event, window, cx| {
                cx.stop_propagation();
                if closes && event.button == MouseButton::Left {
                    dismiss(window, cx);
                }
            })
            .child(scrim);
        gpui::base::Dialog::new(cx)
            .open(true)
            .accessibility_id(self.id.to_string())
            .accessibility_label(title)
            .when_some(description, |dialog, text| {
                dialog.accessibility_description(text)
            })
            .focus_handle(focus)
            // Prompt fields and nested pickers handle Enter/Escape first.
            .close_on_escape(false)
            .close_on_backdrop_press(false)
            // A closed list in the dialog hands its Escape on as an action.
            .request_close(move |_, window, cx| cancel(window, cx))
            .backdrop(scrim)
            .popup(layer)
            .into_any_element()
    }
}
