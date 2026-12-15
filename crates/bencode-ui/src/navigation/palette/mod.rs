mod kinds;
use std::{ops::Range, rc::Rc};

use gpui::{
    Animation, AnimationExt, AnyElement, App, ElementId, Entity, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Point, Role, SharedString, Styled,
    StyledText, Window,
    component::{VirtualListScrollHandle, v_virtual_list},
    div,
    prelude::*,
    px,
};

use crate::{
    forms::{Choice, Down, Enter, OnValue, Pick, Run, TextInput, Up},
    motion,
    primitives::{Backdrop, FocusScope, Icon, IconName, frost, give_back, take_focus},
    theme::{
        ActiveTheme, ControlSize, Elevation, IconSize, InteractiveSurface as _, Radius, TextSize,
    },
    typography::Highlight,
};

pub use kinds::SearchPalette;

/// `text` with the letters a query matched drawn in the accent color.
pub(crate) fn marked(text: SharedString, hits: Vec<Range<usize>>, cx: &App) -> AnyElement {
    let mark = HighlightStyle {
        color: Some(cx.theme().colors.accent),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    StyledText::new(text)
        .with_highlights(hits.into_iter().map(|hit| (hit, mark)))
        .into_any_element()
}

enum Slot {
    /// The list's top or bottom padding, which scrolls with the rows.
    Pad,
    Heading(SharedString),
    Result(usize),
}

struct Matches {
    results: Vec<Choice>,
    items: Vec<Slot>,
    slots: Vec<usize>,
    sizes: Rc<Vec<gpui::Size<gpui::Pixels>>>,
    heading: gpui::Pixels,
    row_height: gpui::Pixels,
    pad: gpui::Pixels,
}

impl Matches {
    fn new(
        groups: Vec<(SharedString, Vec<Choice>)>,
        heading: gpui::Pixels,
        row_height: gpui::Pixels,
        pad: gpui::Pixels,
    ) -> Self {
        let mut results = Vec::new();
        let mut items = vec![Slot::Pad];
        let mut slots = Vec::new();
        let mut sizes = vec![gpui::size(px(0.), pad)];
        for (title, group) in groups {
            if group.is_empty() {
                continue;
            }
            items.push(Slot::Heading(title));
            sizes.push(gpui::size(px(0.), heading));
            for choice in group {
                assert!(!choice.disabled, "disabled search result");
                slots.push(items.len());
                items.push(Slot::Result(results.len()));
                sizes.push(gpui::size(px(0.), row_height));
                results.push(choice);
            }
        }
        items.push(Slot::Pad);
        sizes.push(gpui::size(px(0.), pad));
        Self {
            results,
            items,
            slots,
            sizes: Rc::new(sizes),
            heading,
            row_height,
            pad,
        }
    }
}

/// The row under the keyboard, the query it was set for, and the list's scroll.
struct Cursor {
    at: usize,
    query: Option<String>,
    revision: Option<u64>,
    cached: Option<Rc<Matches>>,
    scroll: VirtualListScrollHandle,
}

/// The query field kept for palette `id`.
pub(crate) fn query_field(
    id: &ElementId,
    placeholder: SharedString,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TextInput> {
    window.use_keyed_state((id.clone(), "query"), cx, |window, cx| {
        TextInput::new(window, cx).placeholder(placeholder)
    })
}

/// A query field over grouped rows. Arrows move, Enter or a click picks, Escape closes.
pub(crate) struct Palette {
    pub id: ElementId,
    pub input: Entity<TextInput>,
    search: kinds::Search,
    revision: Option<u64>,
    /// The row marked whenever the query changes.
    pub start: usize,
    /// Said when no row fits.
    pub empty: SharedString,
    pub on_pick: Option<OnValue>,
    pub on_close: Run,
}

impl Palette {
    /// Over a scrim; a click on it closes. Tab stays inside, and focus returns on every close.
    pub(crate) fn overlay(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let takeover = take_focus((self.id.clone(), "takeover"), window, cx);
        let scope = takeover.read(cx).focus.clone();
        if scope.is_focused(window) {
            window.focus(&self.input.read(cx).focus().clone(), cx);
        }
        let close = self.on_close.clone();
        let close: Run = Rc::new(move |window, cx| {
            give_back(&takeover, window, cx);
            close(window, cx)
        });
        self.on_close = close.clone();
        Backdrop::new((self.id.clone(), "scrim"))
            .on_dismiss(move |window, cx| close(window, cx))
            .child(FocusScope::new(&scope).trap().child(self.card(window, cx)))
    }

    /// The card alone, as in a window of its own.
    pub(crate) fn card(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cursor = window.use_keyed_state((self.id.clone(), "cursor"), cx, |_, _| Cursor {
            at: 0,
            query: None,
            revision: None,
            cached: None,
            scroll: VirtualListScrollHandle::new(),
        });
        let query = self.input.read(cx).text().trim().to_string();
        let theme = cx.theme();
        let row_height = theme
            .control_height(ControlSize::Lg)
            .to_pixels(window.rem_size());
        // The heading's `pt_3 pb_1` around one line of extra-small text at
        // GPUI's default line height (phi), as it measured before the list
        // was virtualized.
        let rem = window.rem_size();
        let heading = gpui::rems(1.0).to_pixels(rem)
            + theme.text_size(TextSize::Xs).to_pixels(rem) * std::f32::consts::GOLDEN_RATIO;
        // `p_2`, inside the scroll so it scrolls away with the rows.
        let pad = gpui::rems(0.5).to_pixels(rem);
        let matches = cursor.update(cx, |cursor, _| {
            if cursor.query.as_deref() != Some(&query) || cursor.revision != self.revision {
                cursor.at = self.start;
                cursor.query = Some(query.clone());
                cursor.revision = self.revision;
                cursor.cached = None;
                cursor.scroll.set_offset(Point::default());
            }
            if let Some(cached) = &cursor.cached
                && cached.heading == heading
                && cached.row_height == row_height
                && cached.pad == pad
            {
                return cached.clone();
            }
            let matches = Rc::new(Matches::new(
                (self.search)(&query),
                heading,
                row_height,
                pad,
            ));
            if self.revision.is_some() {
                cursor.cached = Some(matches.clone());
            }
            matches
        });
        let count = matches.results.len();
        let at = cursor.read(cx).at.min(count.saturating_sub(1));
        let scroll = cursor.read(cx).scroll.clone();

        let go = {
            let (cursor, matches) = (cursor.clone(), matches.clone());

            move |by: isize, cx: &mut App| {
                if count == 0 {
                    return;
                }
                cursor.update(cx, |cursor, cx| {
                    let at = cursor.at.min(count - 1) as isize;
                    cursor.at = (at + by).rem_euclid(count as isize) as usize;
                    let slots = &matches.slots;
                    let head =
                        cursor.at == 0 || (by < 0 && slots[cursor.at] > slots[cursor.at - 1] + 1);
                    // The first and last rows bring the padding into view too.
                    let slot = if cursor.at == 0 {
                        0
                    } else if cursor.at == count - 1 {
                        slots[cursor.at] + 1
                    } else {
                        slots[cursor.at] - usize::from(head)
                    };
                    cursor
                        .scroll
                        .scroll_to_item(slot, gpui::ScrollStrategy::Nearest);
                    cx.notify();
                })
            }
        };
        let pick: Pick = {
            let matches = matches.clone();
            let (id, on_pick, close) = (self.id.clone(), self.on_pick, self.on_close.clone());
            Rc::new(move |ix, window, cx| {
                let value = &matches.results[ix].value;
                log::info!("palette {id:?}: picked {value}");
                close(window, cx);
                if let Some(on_pick) = &on_pick {
                    on_pick(value, window, cx);
                }
            })
        };
        let theme = cx.theme();
        let colors = &theme.colors;
        let enter = pick.clone();
        let list = v_virtual_list(
            self.input.clone(),
            (self.id.clone(), "results"),
            matches.sizes.clone(),
            move |_, range, _, cx| {
                let theme = cx.theme();
                let colors = &theme.colors;
                range
                    .map(|slot| match &matches.items[slot] {
                        Slot::Pad => div().h(pad).into_any_element(),
                        Slot::Heading(title) => div()
                            .px_2()
                            .pt_3()
                            .pb_1()
                            .w_full()
                            .h(heading)
                            .truncate()
                            .text_size(theme.text_size(TextSize::Xs))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.fg_subtle)
                            .child(title.clone())
                            .into_any_element(),
                        Slot::Result(index) => {
                            let ix = *index;
                            let row = &matches.results[ix];
                            let (here, pick) = (ix, pick.clone());
                            div()
                                .id(("row", ix))
                                .debug_selector(move || format!("palette-result-{ix}"))
                                .w_full()
                                .role(Role::ListBoxOption)
                                .aria_selected(ix == at)
                                .aria_label(row.label.clone())
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_3()
                                .h(theme.control_height(ControlSize::Lg))
                                .px_2()
                                .rounded(theme.radius(Radius::Md))
                                .ghost_surface(ix == at, colors.fg)
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    pick(here, window, cx);
                                })
                                .when_some(row.icon, |line, icon| {
                                    line.child(
                                        Icon::new(icon).size(IconSize::Sm).color(colors.fg_muted),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap_2()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(
                                            div().flex_none().child(Highlight::matching(
                                                row.label.clone(),
                                                &query,
                                            )),
                                        )
                                        .when_some(row.note.clone(), |line, detail| {
                                            line.child(
                                                div()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .text_color(colors.fg_subtle)
                                                    .child(Highlight::matching(detail, &query)),
                                            )
                                        }),
                                )
                                .into_any_element()
                        }
                    })
                    .collect()
            },
        )
        .track_scroll(&scroll)
        .size_full();
        let (up, down, escape) = (go.clone(), go, self.on_close);
        let chosen = cursor;
        let radius = theme.radius(Radius::Xl).to_pixels(window.rem_size());
        let card = div()
            .id(self.id.clone())
            .debug_selector(|| "palette-card".into())
            .flex()
            .flex_col()
            .w(theme.palette_size().width)
            .h(theme.palette_size().height)
            .rounded(radius)
            .border_1()
            .border_color(colors.border)
            .shadow(theme.elevation(Elevation::Modal))
            .text_size(theme.text_size(TextSize::Sm))
            .text_color(colors.fg)
            .child(frost::dialog(radius - px(1.0), colors.overlay, cx))
            .capture_action(move |_: &Up, _, cx| {
                cx.stop_propagation();
                up(-1, cx);
            })
            .capture_action(move |_: &Down, _, cx| {
                cx.stop_propagation();
                down(1, cx);
            })
            .capture_action(move |_: &Enter, window, cx| {
                cx.stop_propagation();
                if count > 0 {
                    enter(chosen.read(cx).at.min(count - 1), window, cx);
                }
            })
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    escape(window, cx);
                }
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(colors.border)
                    .text_size(theme.text_size(TextSize::Md))
                    .child(
                        Icon::new(IconName::Search)
                            .size(IconSize::Sm)
                            .color(colors.fg_subtle),
                    )
                    .child(div().flex_1().min_w_0().child(self.input.clone())),
            )
            .child(
                div()
                    .id((self.id.clone(), "list"))
                    .role(Role::ListBox)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .when(count > 0, |body| body.child(list))
                    .when(count == 0, |list| {
                        list.py_2().child(
                            div()
                                .flex()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .text_color(colors.fg_subtle)
                                .child(self.empty),
                        )
                    }),
            );
        // Padding grows the box the scrim centers.
        div().child(card).with_animation(
            (self.id, "in"),
            Animation::new(motion::duration(motion::BASE, cx)).with_easing(motion::ease_out_cubic),
            |card, t| card.opacity(t).pt(motion::NUDGE * (1.0 - t)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, TestAppContext};

    struct Results(Option<SharedString>, Rc<std::cell::Cell<usize>>, u64);

    impl Render for Results {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            let calls = self.1.clone();
            SearchPalette::new(
                "grouped",
                move |_| {
                    calls.set(calls.get() + 1);
                    vec![
                        ("First".into(), vec![Choice::new("first", "First")]),
                        (
                            "Next".into(),
                            (0..1000)
                                .map(|i| Choice::new(i.to_string(), format!("Result {i}")))
                                .collect(),
                        ),
                    ]
                },
                |_, _| {},
            )
            .source_revision(self.2)
            .on_open(move |value, _, cx| {
                view.update(cx, |state, _| state.0 = Some(value.clone()));
            })
        }
    }

    #[gpui::test]
    fn grouped_results_wrap_skip_headers_and_reveal_the_target(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::theme::Theme::init(cx);
            crate::forms::bind_keys(cx);
        });
        let calls = Rc::new(std::cell::Cell::new(0));
        let (view, cx) = cx.add_window_view(|_, _| Results(None, calls.clone(), 1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("palette-result-0").is_some());
        assert!(cx.debug_bounds("palette-result-1000").is_none());
        assert_eq!(calls.get(), 1);
        view.update(cx, |v, cx| {
            v.2 += 1;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(calls.get(), 2);
        cx.simulate_keystrokes("x");
        cx.run_until_parked();
        assert_eq!(calls.get(), 3);
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert!(cx.debug_bounds("palette-result-1000").is_some());
        assert_eq!(calls.get(), 3);
        cx.simulate_keystrokes("down down enter");
        assert_eq!(view.read_with(cx, |v, _| v.0.clone()), Some("0".into()));
    }
}
