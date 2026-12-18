//! Animated labels, entrances and CSS timing curves for animations ported from MonoCode.

use bencode_ui::motion::{BASE, FAST, ease_out_cubic};
use gpui::{
    Animation, AnimationExt, AnyElement, App, ElementId, IntoElement, ParentElement, Styled,
};

use crate::ui::scale::px;

/// Kit animates the label on the mark layer so cached panes stay asleep.
pub(super) fn shimmer_text(text: impl Into<gpui::SharedString>, cx: &App) -> AnyElement {
    shimmer_label(text.into(), 1800, cx)
}

/// Keep the slower sidebar cycle while Kit animates the visible label.
pub(super) fn sidebar_shimmer(text: impl Into<gpui::SharedString>, cx: &App) -> AnyElement {
    shimmer_label(text.into(), 3500, cx)
}

fn shimmer_label(text: gpui::SharedString, cycle_ms: u64, cx: &App) -> AnyElement {
    use bencode_ui::theme::ActiveTheme;
    use gpui::component::shimmer::ShimmerText;

    let label = gpui::div()
        .whitespace_nowrap()
        .text_color(cx.theme().colors.fg_subtle);
    if crate::ui::spinner::still(cx) {
        return label.child(text).into_any_element();
    }
    crate::ui::marks::animated_mark(label.child(text.clone()).into_any_element(), move |cx| {
        ShimmerText::new(text.clone())
            .whitespace_nowrap()
            .text_color(cx.theme().colors.fg_subtle)
            .highlight_color(cx.theme().colors.fg)
            .duration(std::time::Duration::from_millis(cycle_ms))
            .into_any_element()
    })
}

/// Kit animates the skeleton on the mark layer so cached regions stay asleep.
pub(super) fn skeleton(height: gpui::Pixels, cx: &App) -> AnyElement {
    use crate::ui::tokens::{Fill, Tone as _};
    use bencode_ui::theme::ActiveTheme;

    let placeholder = gpui::div().w_full().h(height).rounded_sm().bg(cx
        .theme()
        .colors
        .fg
        .fill(Fill::Strong));
    if crate::ui::spinner::still(cx) {
        return placeholder.into_any_element();
    }
    crate::ui::marks::animated_mark(placeholder.into_any_element(), move |_| {
        gpui::component::skeleton::Skeleton::new()
            .h(height)
            .rounded_sm()
            .into_any_element()
    })
}

/// Lift a dialog into place once. Keep the same key as its contents update.
pub(super) fn dialog(
    card: impl Styled + IntoElement + 'static,
    id: &'static str,
    cx: &App,
) -> AnyElement {
    enter(card, id.into(), BASE, 6.0, cx)
}

/// Switch just the contents, keeping the surrounding controls stationary.
pub(super) fn page(
    content: impl Styled + IntoElement + 'static,
    id: impl Into<ElementId>,
    cx: &App,
) -> AnyElement {
    enter(content, id.into(), FAST, 3.0, cx)
}

fn enter(
    element: impl Styled + IntoElement + 'static,
    id: ElementId,
    duration: std::time::Duration,
    travel: f32,
    cx: &App,
) -> AnyElement {
    if crate::ui::spinner::still(cx) {
        return element.into_any_element();
    }
    element
        .relative()
        .with_animation(
            id,
            Animation::new(duration).with_easing(ease_out_cubic),
            move |el, t| el.opacity(0.55 + 0.45 * t).top(px(travel * (1.0 - t))),
        )
        .into_any_element()
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` as a GPUI easing: progress at time
/// `t` (0..1), found by bisecting the curve's x.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> impl Fn(f32) -> f32 {
    move |t: f32| {
        let t = t.clamp(0.0, 1.0);
        let curve = |s: f32, a: f32, b: f32| {
            let inv = 1.0 - s;
            3.0 * inv * inv * s * a + 3.0 * inv * s * s * b + s * s * s
        };
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..24 {
            let mid = (lo + hi) / 2.0;
            if curve(mid, x1, x2) < t {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        curve((lo + hi) / 2.0, y1, y2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_end_and_lead_like_css() {
        let ease = cubic_bezier(0.32, 0.72, 0.0, 1.0);
        assert!(ease(0.0).abs() < 1e-3 && (ease(1.0) - 1.0).abs() < 1e-3);
        assert!(
            ease(0.5) > 0.8,
            "MonoCode's push is front-loaded: {}",
            ease(0.5)
        );
        let linear = cubic_bezier(0.0, 0.0, 1.0, 1.0);
        assert!((linear(0.3) - 0.3).abs() < 1e-2);
    }
}
