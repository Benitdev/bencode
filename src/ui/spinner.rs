//! The busy marks that show while agents run, stepped by the app's clock
//! (`start_clock`) rather than by per-frame animation: `with_animation`
//! asks for every frame and notifies the view it is drawn in, which for
//! these is the whole app, so one busy figure on the rail kept BenCode
//! redrawing at the display's rate for as long as an agent ran anywhere.
//! Each mark reads where it is from one epoch, so they move in step and the
//! clock's tick is the only redraw they need.
//!
//! MonoCode `TerminalSpinner` (a braille spinner, one frame every 80ms),
//! and in place of their frame-driven forms: the rail's figure beat
//! (`--mascot-beat`) and pulse (`animate-pulse`, [`pulse`]), and
//! the ring of bencode-ui's `Spinner`.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use bencode_ui::motion::Spinner;
use bencode_ui::primitives::IconName;
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{AnyElement, App, Hsla, IntoElement, ParentElement, Styled, TextAlign, div};

use crate::ui::scale::px;
use crate::ui::tokens::Text;

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// How long each glyph shows; the app's clock redraws this often while
/// agents run.
pub const FRAME: Duration = Duration::from_millis(80);
/// The ring turns more smoothly while a running thread is in view.
pub const WATCHED_FRAME: Duration = Duration::from_millis(33);
/// Tailwind `animate-pulse`: one breath.
const PULSE: Duration = Duration::from_secs(2);
/// One start for every spinner, so they turn together.
fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Time on the clock every mark reads.
pub(super) fn elapsed() -> Duration {
    epoch().elapsed()
}

/// How far through a `period`-long cycle the clock is now, 0..1.
pub fn cycle(period: Duration) -> f32 {
    cycle_at(epoch().elapsed(), period)
}

/// How long until the next `step` boundary of the shared epoch: a clock
/// that wakes then redraws a stepped mark the moment it moves.
pub fn until_step(step: Duration) -> Duration {
    until_step_at(epoch().elapsed(), step)
}

/// How far through a `period`-long cycle the clock is, `offset` ahead of
/// the shared epoch (a mark that should not move in unison with the rest).
pub fn cycle_offset(period: Duration, offset: Duration) -> f32 {
    cycle_at(epoch().elapsed() + offset, period)
}

/// How long until the cycle (`period`, `offset` ahead) next crosses one of
/// `edges` (fractions of the period): when a mark stepped at those edges
/// changes next.
pub fn until_edge(period: Duration, offset: Duration, edges: &[f32]) -> Duration {
    until_edge_at(epoch().elapsed() + offset, period, edges)
}

fn until_edge_at(elapsed: Duration, period: Duration, edges: &[f32]) -> Duration {
    let period_ms = period.as_millis().max(1) as f32;
    let at = (elapsed.as_millis() as f32) % period_ms;
    let left = edges
        .iter()
        .map(|edge| {
            let edge = edge * period_ms;
            if edge > at {
                edge - at
            } else {
                edge + period_ms - at
            }
        })
        .fold(period_ms, f32::min);
    Duration::from_millis(left.ceil() as u64 + 1)
}

fn until_step_at(elapsed: Duration, step: Duration) -> Duration {
    let step = step.as_millis().max(1);
    let left = step - elapsed.as_millis() % step;
    // Just past the boundary, so the mark has moved when it is drawn.
    Duration::from_millis(left as u64 + 1)
}

pub(super) fn cycle_at(elapsed: Duration, period: Duration) -> f32 {
    let period = period.as_millis().max(1);
    (elapsed.as_millis() % period) as f32 / period as f32
}

/// Motion held still: the system's reduced motion, or bencode-ui's.
pub fn still(cx: &App) -> bool {
    cx.reduce_motion() || cx.theme().reduced_motion
}

/// Which of the clock's frames it is now: a view drawn outside the app
/// (the floating chat) redraws its marks when this moves on.
pub fn frame_count() -> u64 {
    (epoch().elapsed().as_millis() / FRAME.as_millis()) as u64
}

/// The glyph shown now: the first one when motion is reduced.
fn frame_at(elapsed: Duration, reduced: bool) -> &'static str {
    if reduced {
        return FRAMES[0];
    }
    FRAMES[(elapsed.as_millis() / FRAME.as_millis()) as usize % FRAMES.len()]
}

/// The spinner in `color`, a busy mark (`ui/marks.rs`).
pub fn terminal_spinner(color: Hsla, cx: &App) -> impl IntoElement {
    crate::ui::marks::mark(
        move |cx| {
            div()
                .w(px(12.0))
                .flex_none()
                .text_size(Text::Sm.px())
                .line_height(px(11.0))
                // The glyph is narrower than its box: centred, it sits
                // where a tile or an icon slot centres the box.
                .text_align(TextAlign::Center)
                .text_color(color)
                .child(frame_at(epoch().elapsed(), still(cx)))
                .into_any_element()
        },
        cx,
    )
}

/// Tailwind `animate-pulse` as an opacity: full, down to half at the
/// midpoint, and back; full while motion is held still.
pub fn pulse(cx: &App) -> f32 {
    if still(cx) {
        return 1.0;
    }
    pulse_at(cycle(PULSE))
}

/// A round dot `size` across in `color`, pulsing: a busy mark
/// (`ui/marks.rs`).
pub fn pulse_dot(color: Hsla, size: f32, cx: &App) -> AnyElement {
    crate::ui::marks::mark(
        move |cx| {
            div()
                .flex_none()
                .size(px(size))
                .rounded_full()
                .bg(color)
                .opacity(pulse(cx))
                .into_any_element()
        },
        cx,
    )
}

fn pulse_at(t: f32) -> f32 {
    (t * TAU).cos() * 0.25 + 0.75
}

/// A rotating icon stepped by the app's clock.
pub fn spinning_icon(icon: IconName, size: IconSize, color: Hsla, cx: &App) -> AnyElement {
    crate::ui::marks::mark(
        move |cx| {
            Spinner::icon_at(
                icon,
                size,
                color,
                (!still(cx)).then(|| cycle(Spinner::ICON_PERIOD)),
            )
        },
        cx,
    )
}

/// The standard busy indicator for text and icon buttons.
pub fn loading_icon(size: IconSize, color: Hsla, cx: &App) -> AnyElement {
    spinning_icon(IconName::LoaderCircle, size, color, cx)
}

/// `loading_icon` turning on its own, for a button inside a popover that
/// opens over a region: the mark layer paints under such a popover.
#[allow(clippy::disallowed_methods)]
pub fn popover_loading_icon(size: IconSize, color: Hsla, _: &App) -> AnyElement {
    Spinner::new("popover-loading")
        .icon(IconName::LoaderCircle)
        .size(size)
        .color(color)
        .into_any_element()
}

/// The component library's ring stepped by the app's clock.
pub fn ring(size: IconSize, cx: &App) -> AnyElement {
    crate::ui::marks::mark(
        move |cx| {
            Spinner::ring_at(
                size,
                cx.theme().colors.fg_muted,
                (!still(cx)).then(|| cycle(Spinner::RING_PERIOD)),
                cx,
            )
        },
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_lasts_80ms_and_the_ring_repeats() {
        assert_eq!(frame_at(Duration::ZERO, false), FRAMES[0]);
        assert_eq!(frame_at(Duration::from_millis(79), false), FRAMES[0]);
        assert_eq!(frame_at(Duration::from_millis(80), false), FRAMES[1]);
        assert_eq!(frame_at(Duration::from_millis(800), false), FRAMES[0]);
    }

    #[test]
    fn reduced_motion_holds_the_first_frame() {
        assert_eq!(frame_at(Duration::from_millis(240), true), FRAMES[0]);
    }

    #[test]
    fn a_cycle_runs_from_0_to_1_and_starts_over() {
        let period = Duration::from_millis(400);
        assert_eq!(cycle_at(Duration::ZERO, period), 0.0);
        assert_eq!(cycle_at(Duration::from_millis(100), period), 0.25);
        assert_eq!(cycle_at(Duration::from_millis(500), period), 0.25);
    }

    #[test]
    fn the_clock_wakes_just_past_the_next_step() {
        let step = Duration::from_millis(1800);
        assert_eq!(
            until_step_at(Duration::from_millis(300), step),
            Duration::from_millis(1501)
        );
        assert_eq!(
            until_step_at(Duration::from_millis(1800), step),
            Duration::from_millis(1801)
        );
    }

    #[test]
    fn a_pulse_dips_to_half_and_comes_back() {
        assert_eq!(pulse_at(0.0), 1.0);
        assert!((pulse_at(0.5) - 0.5).abs() < 1e-6);
        assert!((pulse_at(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_next_edge_is_the_nearest_ahead() {
        let period = Duration::from_millis(1000);
        let at = |ms| until_edge_at(Duration::from_millis(ms), period, &[0.5, 0.9]);
        assert_eq!(at(100), Duration::from_millis(401));
        assert_eq!(at(600), Duration::from_millis(301));
        assert_eq!(at(950), Duration::from_millis(551));
    }
}
