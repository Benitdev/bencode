use gpui::{
    Context, FocusHandle, IntoElement, KeyBinding, KeyUpEvent, Keystroke, ParentElement, Render,
    Styled, TestAppContext, VisualTestContext, Window, div, px,
};

use super::{Button, SegmentedControl};
use crate::{
    primitives::{FocusNext, FocusScope},
    theme::Theme,
};

/// One button that counts its presses.
struct Bench {
    root: FocusHandle,
    loading: bool,
    presses: usize,
}

impl Render for Bench {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        FocusScope::new(&self.root).root().size_full().child(
            Button::new("save", "Save")
                .loading(self.loading)
                .on_click(move |_, _, cx| view.update(cx, |bench, _| bench.presses += 1)),
        )
    }
}

fn press(key: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse(key).expect("a key"),
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_loading_button_ignores_presses_and_keeps_its_tab_stop(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(cx);
        cx.bind_keys([KeyBinding::new("tab", FocusNext, None)]);
    });
    let (view, cx) = cx.add_window_view(|_, cx| Bench {
        root: cx.focus_handle(),
        loading: true,
        presses: 0,
    });
    let root = view.read_with(cx, |bench, _| bench.root.clone());
    cx.update(|window, cx| window.focus(&root, cx));
    press("tab", cx);
    press("enter", cx);
    assert_eq!(view.read_with(cx, |bench, _| bench.presses), 0);
    view.update(cx, |bench, cx| {
        bench.loading = false;
        cx.notify();
    });
    cx.run_until_parked();
    press("enter", cx);
    assert_eq!(
        view.read_with(cx, |bench, _| bench.presses),
        1,
        "focus stayed on it"
    );
}

#[gpui::test]
fn tab_skips_disabled_icon_and_activates_the_next_once(cx: &mut TestAppContext) {
    use super::IconButton;
    use crate::primitives::IconName;

    struct Toolbar {
        root: FocusHandle,
        presses: Vec<&'static str>,
    }

    impl Render for Toolbar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            FocusScope::new(&self.root)
                .root()
                .size_full()
                .children(["disabled", "enabled"].map(|id| {
                    IconButton::new(id, IconName::X)
                        .disabled(id == "disabled")
                        .on_click(cx.listener(move |this, _, _, _| this.presses.push(id)))
                }))
        }
    }

    cx.update(crate::init_for_tests);
    let (view, cx) = cx.add_window_view(|_, cx| Toolbar {
        root: cx.focus_handle(),
        presses: Vec::new(),
    });
    let root = view.read_with(cx, |toolbar, _| toolbar.root.clone());
    cx.update(|window, cx| window.focus(&root, cx));
    press("tab", cx);
    press("enter", cx);
    view.read_with(cx, |toolbar, _| assert_eq!(toolbar.presses, ["enabled"]));
}

/// Segments whose chosen value left with a change of list.
struct Stale;

impl Render for Stale {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(300.0)).child(
            SegmentedControl::new("views", "gone")
                .segment("list", "List", None)
                .segment("grid", "Grid", None),
        )
    }
}

#[gpui::test]
fn a_choice_missing_from_its_segments_marks_none(cx: &mut TestAppContext) {
    cx.update(Theme::init);
    let (_, cx) = cx.add_window_view(|_, _| Stale);
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
    }
    assert!(cx.debug_bounds("segment list").is_some());
    assert!(
        cx.debug_bounds("segment-thumb").is_none(),
        "no thumb marks a choice"
    );
}

#[gpui::test]
fn toggles_activate_once_on_space_and_enter(cx: &mut TestAppContext) {
    use super::Toggles;

    struct Days {
        root: FocusHandle,
        mon: bool,
        events: Vec<bool>,
    }

    impl Render for Days {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            FocusScope::new(&self.root).root().size_full().child(
                Toggles::new("days")
                    .option("mon", "Mon", self.mon)
                    .on_toggle(move |_, next, _, cx| {
                        view.update(cx, |days, cx| {
                            days.mon = next;
                            days.events.push(next);
                            cx.notify();
                        });
                    }),
            )
        }
    }

    cx.update(crate::init_for_tests);
    let (view, cx) = cx.add_window_view(|_, cx| Days {
        root: cx.focus_handle(),
        mon: false,
        events: Vec::new(),
    });
    let root = view.read_with(cx, |days, _| days.root.clone());
    cx.update(|window, cx| window.focus(&root, cx));
    press("tab", cx);
    press("space", cx);
    press("enter", cx);
    view.read_with(cx, |days, _| {
        assert_eq!(days.events, [true, false]);
        assert!(!days.mon);
    });
}

#[gpui::test]
fn small_segments_match_the_inbox_label_metrics(cx: &mut TestAppContext) {
    use crate::{
        theme::{ActiveTheme, ControlSize, TextSize},
        typography::Ellipsis,
    };
    use gpui::{FontWeight, InteractiveElement};

    struct Inbox;
    impl Render for Inbox {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(254.))
                .child(
                    SegmentedControl::new("inbox-kind", "all")
                        .size(ControlSize::Sm)
                        .segment("all", "All 0", None)
                        .segment("issues", "Issues 0", None)
                        .segment("prs", "PRs 0", None),
                )
                .child(
                    div().flex().child(
                        div()
                            .debug_selector(|| "reference-label".into())
                            .text_size(cx.theme().text_size(TextSize::Sm))
                            .font_weight(FontWeight::MEDIUM)
                            .child(Ellipsis::new("Issues 0")),
                    ),
                )
        }
    }
    cx.update(Theme::init);
    let (_, cx) = cx.add_window_view(|_, _| Inbox);
    cx.run_until_parked();
    let label = cx.debug_bounds("segment-label issues").unwrap();
    let reference = cx.debug_bounds("reference-label").unwrap();
    assert_eq!(label.size, reference.size);
    let segment = cx.debug_bounds("segment issues").unwrap();
    assert!((label.center().x - segment.center().x).abs() <= px(1.));
    assert!((label.center().y - segment.center().y).abs() <= px(1.));
}
