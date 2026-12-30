use gpui::{
    Context, IntoElement, KeyUpEvent, Keystroke, Modifiers, MouseButton, ParentElement, Pixels,
    Point, Render, ScrollDelta, ScrollEvent, ScrollHandle, ScrollSource, Styled, TestAppContext,
    TouchPhase, VisualTestContext, Window, div, point, prelude::*, px,
};
use jiff::civil::{DateTime, Time, date, time};

use super::setup;
use crate::forms::{Choice, DateTimePicker, MultiSelect, Select, TimePicker};

/// A wheel turned down by a few lines at `at`.
pub(super) fn wheel(at: Point<Pixels>) -> ScrollEvent {
    ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    }
}

/// Opens the focused field's popup from the keyboard.
fn open_with_enter(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    cx.run_until_parked();
}

/// A long select at the top of a page that scrolls.
struct Page(ScrollHandle);

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let choices = (0..40).map(|ix| Choice::new(format!("{ix}"), format!("Choice {ix}")));
        div()
            .id("page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.0)
            .child(div().w(px(200.0)).child(Select::new("long", choices)))
            .child(div().h(px(2000.0)))
    }
}

#[gpui::test]
fn a_wheel_over_an_open_list_leaves_the_page(cx: &mut TestAppContext) {
    setup(cx);
    let page = ScrollHandle::new();
    let (_, cx) = cx.add_window_view({
        let page = page.clone();
        |_, _| Page(page)
    });
    open_with_enter(cx);
    let list = cx.debug_bounds("option-list").expect("the list opens");
    cx.simulate_event(wheel(list.center()));
    cx.run_until_parked();
    assert_eq!(page.offset().y, px(0.0), "the page stayed");
}

/// A time picker at the top of a page that scrolls.
struct Clock(ScrollHandle);

impl Render for Clock {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.0)
            .child(
                div()
                    .w(px(200.0))
                    .child(TimePicker::new("at", time(8, 0, 0, 0))),
            )
            .child(div().h(px(2000.0)))
    }
}

#[gpui::test]
fn a_wheel_over_an_open_time_picker_leaves_the_page(cx: &mut TestAppContext) {
    setup(cx);
    let page = ScrollHandle::new();
    let (_, cx) = cx.add_window_view({
        let page = page.clone();
        |_, _| Clock(page)
    });
    open_with_enter(cx);
    let minutes = cx.debug_bounds("time-minutes").expect("the picker opens");
    cx.simulate_event(wheel(minutes.center()));
    cx.run_until_parked();
    assert_eq!(page.offset().y, px(0.0), "the page stayed");
}

/// Presses and releases with a frame between, as a hand does.
fn click(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

struct Moment(DateTime);

impl Render for Moment {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        div()
            .size_full()
            .child(
                DateTimePicker::new("moment", Some(self.0)).on_change(move |at, _, cx| {
                    view.update(cx, |view, cx| {
                        view.0 = at;
                        cx.notify();
                    })
                }),
            )
    }
}

#[gpui::test]
fn a_clicked_hour_lands_and_the_picker_stays(cx: &mut TestAppContext) {
    setup(cx);
    let (view, cx) = cx.add_window_view(|_, _| Moment(date(2026, 9, 10).at(8, 0, 0, 0)));
    open_with_enter(cx);
    let hours = cx.debug_bounds("time-hours").expect("the picker opens");
    click(hours.center(), cx);
    assert_ne!(view.read_with(cx, |view, _| view.0.hour()), 8);
    let minutes = cx.debug_bounds("time-minutes").expect("still open");
    click(minutes.center(), cx);
    assert_ne!(view.read_with(cx, |view, _| view.0.minute()), 0);
}

struct Hour(Time);

impl Render for Hour {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        div()
            .size_full()
            .child(TimePicker::new("hour", self.0).on_change(move |at, _, cx| {
                view.update(cx, |view, cx| {
                    view.0 = at;
                    cx.notify();
                })
            }))
    }
}

#[gpui::test]
fn up_is_later_after_a_clicked_hour_too(cx: &mut TestAppContext) {
    setup(cx);
    let (view, cx) = cx.add_window_view(|_, _| Hour(time(8, 0, 0, 0)));
    open_with_enter(cx);
    let hours = cx.debug_bounds("time-hours").expect("the picker opens");
    click(hours.center(), cx);
    let clicked = view.read_with(cx, |view, _| view.0);
    assert_ne!(clicked.hour(), 8);
    cx.simulate_keystrokes("up");
    let later = |minutes| clicked.saturating_add(jiff::SignedDuration::from_mins(minutes));
    assert_eq!(view.read_with(cx, |view, _| view.0), later(1));
    // Nor does a cell Tab reached take the arrows.
    cx.simulate_keystrokes("tab up");
    assert_eq!(view.read_with(cx, |view, _| view.0), later(2));
}

struct Tags {
    chosen: Vec<String>,
    commits: usize,
}

impl Render for Tags {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let choices = ["one", "two", "three"].map(|name| Choice::new(name, name));
        div().size_full().child(
            div().w(px(300.0)).child(
                MultiSelect::new("tags", choices)
                    .selected(self.chosen.iter().cloned())
                    .on_change(move |values, _, cx| {
                        view.update(cx, |view, cx| {
                            view.chosen = values.iter().map(|value| value.to_string()).collect();
                            view.commits += 1;
                            cx.notify();
                        })
                    }),
            ),
        )
    }
}

#[gpui::test]
fn a_press_on_an_open_multi_select_closes_it(cx: &mut TestAppContext) {
    setup(cx);
    let (view, cx) = cx.add_window_view(|_, _| Tags {
        chosen: vec!["one".into()],
        commits: 0,
    });
    cx.run_until_parked();
    let field = point(px(200.0), px(14.0));
    click(field, cx);
    assert!(cx.debug_bounds("option-list").is_some(), "a press opens it");
    click(field, cx);
    assert!(
        cx.debug_bounds("option-list").is_none(),
        "another closes it"
    );

    // A chip's x takes the chip off and opens nothing.
    for x in (20..70).step_by(4) {
        click(point(px(x as f32), px(14.0)), cx);
        let listed = cx.debug_bounds("option-list").is_some();
        if view.read_with(cx, |view, _| view.commits) > 0 {
            assert!(!listed, "taking a chip off opens nothing");
            break;
        }
        if listed {
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
    }
    assert!(view.read_with(cx, |view, _| view.chosen.is_empty()));
}

struct Named;

impl Render for Named {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Select::new("scale", [Choice::new("1", "Full size")])
            .label("Interface scale")
            .selected("1")
    }
}

#[gpui::test]
fn a_select_tells_its_name_and_value(cx: &mut TestAppContext) {
    setup(cx);
    let (_, cx) = cx.add_window_view(|_, _| Named);
    cx.simulate_accessibility_activation();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let tree = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree");
    assert!(tree.contains("Interface scale"), "{tree}");
    assert!(tree.contains("Full size"), "{tree}");
}
