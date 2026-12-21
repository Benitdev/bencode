use gpui::{
    Axis, Context, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement, Pixels,
    Point, Render, Styled, TestAppContext, VisualTestContext, Window, div, point, px,
};

use super::SplitPane;
use crate::theme::Theme;

/// Three panes given two sizes.
struct Lagging;

impl Render for Lagging {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let pane = |name: &'static str| div().debug_selector(move || name.into()).size_full();
        div().w(px(300.0)).h(px(100.0)).child(
            SplitPane::new("lagging", Axis::Horizontal, px(10.0))
                .sizes(&[1.0, 3.0])
                .pane(pane("first"))
                .pane(pane("second"))
                .pane(pane("third")),
        )
    }
}

#[gpui::test]
fn sizes_that_lag_their_panes_split_evenly(cx: &mut TestAppContext) {
    cx.update(Theme::init);
    let (_, cx) = cx.add_window_view(|_, _| Lagging);
    cx.run_until_parked();
    let widths =
        ["first", "second", "third"].map(|name| cx.debug_bounds(name).expect(name).size.width);
    assert_eq!(widths[0], widths[2]);
    assert_eq!(widths[1], widths[2]);
}

/// Two panes that may grow a third, with sizes that may turn invalid.
struct Changing {
    grown: bool,
    invalid: bool,
}

impl Render for Changing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let pane = |name: &'static str| div().debug_selector(move || name.into()).size_full();
        let sizes = if self.invalid { [0.0, 0.0] } else { [1.0, 1.0] };
        let mut split = SplitPane::new("changing", Axis::Horizontal, px(10.0))
            .sizes(&sizes)
            .pane(pane("first"))
            .pane(pane("second"));
        if self.grown {
            split = split.pane(pane("third"));
        }
        div().w(px(300.0)).h(px(100.0)).child(split)
    }
}

fn drag_divider(cx: &mut VisualTestContext) -> Point<Pixels> {
    cx.run_until_parked();
    let first = cx.debug_bounds("first").expect("first");
    let second = cx.debug_bounds("second").expect("second");
    let grab = point((first.right() + second.left()) / 2.0, px(50.0));
    cx.simulate_mouse_move(grab, None, Modifiers::none());
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
    // Past the 12px the middle snaps within (the drag anchors at 8px).
    for step in [8.0, 8.0, 40.0] {
        cx.simulate_mouse_move(
            grab + point(px(step), px(0.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
    }
    let moved = cx.debug_bounds("first").expect("first").size.width;
    assert!(moved > first.size.width, "the drag moved the divider");
    grab
}

#[gpui::test]
fn a_pane_added_mid_drag_drops_the_drag(cx: &mut TestAppContext) {
    cx.update(Theme::init);
    let (host, cx) = cx.add_window_view(|_, _| Changing {
        grown: false,
        invalid: false,
    });
    let grab = drag_divider(cx);
    host.update(cx, |host, cx| {
        host.grown = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_mouse_move(
        grab + point(px(24.0), px(0.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("third").is_some());
}

#[gpui::test]
fn invalid_sizes_after_a_drag_split_evenly(cx: &mut TestAppContext) {
    cx.update(Theme::init);
    let (host, cx) = cx.add_window_view(|_, _| Changing {
        grown: false,
        invalid: false,
    });
    let grab = drag_divider(cx);
    cx.simulate_mouse_up(
        grab + point(px(16.0), px(0.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    host.update(cx, |host, cx| {
        host.invalid = true;
        cx.notify();
    });
    cx.run_until_parked();
    let first = cx.debug_bounds("first").expect("first").size.width;
    let second = cx.debug_bounds("second").expect("second").size.width;
    assert_eq!(first, second);
}

#[gpui::test]
fn a_double_click_on_the_divider_evens_out_its_panes(cx: &mut TestAppContext) {
    cx.update(Theme::init);
    let (_, cx) = cx.add_window_view(|_, _| Changing {
        grown: false,
        invalid: false,
    });
    let grab = drag_divider(cx);
    cx.simulate_mouse_up(
        grab + point(px(40.0), px(0.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    let first = cx.debug_bounds("first").expect("first");
    let second = cx.debug_bounds("second").expect("second");
    assert!(first.size.width > second.size.width);
    let divider = point((first.right() + second.left()) / 2.0, px(50.0));
    cx.simulate_click(divider, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        position: divider,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: divider,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    cx.run_until_parked();
    let first = cx.debug_bounds("first").expect("first").size.width;
    let second = cx.debug_bounds("second").expect("second").size.width;
    assert!((first - second).abs() < px(1.0), "{first:?} vs {second:?}");
}

struct Stacked;

impl Render for Stacked {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let pane = |name: &'static str| div().debug_selector(move || name.into()).size_full();
        div().w(px(180.)).h(px(300.)).child(
            SplitPane::new("stacked", Axis::Vertical, px(20.))
                .gap(px(8.))
                .pane(pane("top"))
                .pane(pane("bottom")),
        )
    }
}

#[gpui::test]
fn vertical_handle_drags_from_the_center_of_the_gap(cx: &mut TestAppContext) {
    cx.update(Theme::init);
    let (_, cx) = cx.add_window_view(|_, _| Stacked);
    cx.run_until_parked();
    let top = cx.debug_bounds("top").expect("top");
    let bottom = cx.debug_bounds("bottom").expect("bottom");
    assert_eq!(bottom.top() - top.bottom(), px(8.));
    let grab = point(px(90.), (top.bottom() + bottom.top()) / 2.);
    cx.simulate_mouse_move(grab, None, Modifiers::none());
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
    for dy in [8., 8., 48.] {
        cx.simulate_mouse_move(
            grab + point(px(0.), px(dy)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(
        grab + point(px(0.), px(48.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("top").expect("top").size.height > top.size.height);
}

struct EchoingPair {
    shares: [f32; 2],
}

impl Render for EchoingPair {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let pane = |name: &'static str| div().debug_selector(move || name.into()).size_full();
        div().w(px(300.)).h(px(120.)).child(
            SplitPane::new("echo-pair", Axis::Horizontal, px(20.))
                .gap(px(8.))
                .sizes(&self.shares)
                .on_resize(move |shares, _, cx| {
                    if let [a, b] = shares {
                        let _ = view.update(cx, |this, cx| {
                            this.shares = [*a, *b];
                            cx.notify();
                        });
                    }
                })
                .pane(pane("left"))
                .pane(pane("right")),
        )
    }
}

#[gpui::test]
fn echoing_pair_shares_does_not_shift_after_drag(cx: &mut TestAppContext) {
    cx.update(Theme::init);
    let (view, cx) = cx.add_window_view(|_, _| EchoingPair { shares: [0.5, 0.5] });
    cx.run_until_parked();
    let left = cx.debug_bounds("left").expect("left");
    let right = cx.debug_bounds("right").expect("right");
    let grab = point((left.right() + right.left()) / 2., px(60.));
    cx.simulate_mouse_move(grab, None, Modifiers::none());
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
    for dx in [12., 48.] {
        cx.simulate_mouse_move(
            grab + point(px(dx), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(
        grab + point(px(48.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    let settled = cx.debug_bounds("left").expect("left").size.width;
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let after = cx.debug_bounds("left").expect("left").size.width;
    assert_eq!(settled, after);
}
