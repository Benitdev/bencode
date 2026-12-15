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
//! (`--mascot-beat`) and pulse (`animate-pulse`, [`pulse`]), bencode-ui's `ShimmerText` and
//! the ring of bencode-ui's `Spinner`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bencode_ui::motion::Spinner;
use bencode_ui::primitives::IconName;
use bencode_ui::theme::{ActiveTheme, IconSize, Mix};
use gpui::{
    AnyElement, App, Bounds, DecorationRun, Font, Hsla, IntoElement, LineLayout, ParentElement,
    Pixels, Styled, TextAlign, TextRun, Window, canvas, div,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::ui::scale::px;
use crate::ui::tokens::Text;

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// How long each glyph shows; the app's clock redraws this often while
/// agents run.
pub const FRAME: Duration = Duration::from_millis(80);
/// The clock's tick while a running thread is in view: its ring and
/// shimmer turn smoothly where they are watched.
pub const WATCHED_FRAME: Duration = Duration::from_millis(33);
/// bencode-ui `ShimmerText`'s sweep.
const SHIMMER: Duration = Duration::from_millis(1800);
/// Tailwind `animate-pulse`: one breath.
const PULSE: Duration = Duration::from_secs(2);
/// One start for every spinner, so they turn together.
fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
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

fn cycle_at(elapsed: Duration, period: Duration) -> f32 {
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

/// bencode-ui `ShimmerText`: a band of light sweeping `text` while it waits, a
/// busy mark (`ui/marks.rs`).
pub fn shimmer(text: impl Into<gpui::SharedString>, cx: &App) -> AnyElement {
    shimmer_label(text.into(), false, cx)
}

pub fn sidebar_shimmer(text: impl Into<gpui::SharedString>, cx: &App) -> AnyElement {
    shimmer_label(text.into(), true, cx)
}

fn shimmer_label(text: gpui::SharedString, sidebar: bool, cx: &App) -> AnyElement {
    let dim = cx.theme().colors.fg_subtle;
    let layout_el = div()
        .whitespace_nowrap()
        .text_color(dim)
        .child(text.clone())
        .into_any_element();
    if still(cx) {
        return layout_el;
    }
    crate::ui::marks::mark_with_layout(
        layout_el,
        move |cx| shimmer_overlay(text.clone(), sidebar, cx),
        cx,
    )
}

const SHIMMER_LAYOUT_CACHE_CAP: usize = 64;

// Both edges of the quarter-width glow clear the label during the pause.
fn sidebar_band(elapsed: Duration) -> f32 {
    const SWEEP: Duration = Duration::from_millis(2700);
    const PAUSE: Duration = Duration::from_millis(800);
    let phase = cycle_at(elapsed, SWEEP + PAUSE);
    let progress = phase * (SWEEP + PAUSE).as_secs_f32() / SWEEP.as_secs_f32();
    -0.25 + 1.5 * progress.min(1.0)
}

fn shimmer_overlay(text: gpui::SharedString, sidebar: bool, cx: &App) -> AnyElement {
    let colors = &cx.theme().colors;
    let (dim, lit) = (colors.fg_subtle, colors.fg);
    let band = if sidebar {
        sidebar_band(epoch().elapsed())
    } else {
        -0.3 + 1.6 * cycle(SHIMMER)
    };
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window: &mut Window, cx: &mut App| {
            if text.is_empty() {
                return;
            }
            thread_local! {
                static LAYOUTS: RefCell<HashMap<(gpui::SharedString, Font, u32), Arc<LineLayout>>> =
                    RefCell::new(HashMap::new());
            }
            let style = window.text_style();
            let font = style.font();
            let font_size = style.font_size.to_pixels(window.rem_size());
            let line_height = window.line_height();
            let key = (text.clone(), font.clone(), f32::from(font_size).to_bits());
            let layout = LAYOUTS.with(|cache| {
                if let Some(hit) = cache.borrow().get(&key) {
                    return Arc::clone(hit);
                }
                let run = TextRun {
                    len: text.len(),
                    font,
                    color: gpui::transparent_black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window
                    .text_system()
                    .layout_line(&text, font_size, &[run], None);
                let mut cache = cache.borrow_mut();
                if cache.len() >= SHIMMER_LAYOUT_CACHE_CAP {
                    cache.clear();
                }
                cache.insert(key, Arc::clone(&shaped));
                shaped
            });
            // The mark layer restores the row's clip mask. Ignore the hidden
            // suffix when timing the sweep, but still decorate every byte.
            let visible = if sidebar {
                let width = bounds.intersect(&window.content_mask().bounds).size.width;
                if width < layout.width {
                    layout.closest_index_for_x(width)
                } else {
                    text.len()
                }
            } else {
                text.len()
            };
            let runs: Vec<DecorationRun> =
                visible_shimmer_runs(&text, visible, band, |at| dim.mix(&lit, at))
                    .into_iter()
                    .map(|(range, color)| DecorationRun {
                        len: range.len() as u32,
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    })
                    .collect();
            let painted = layout.paint(
                bounds.origin,
                line_height,
                TextAlign::Left,
                None,
                &runs,
                window,
                cx,
            );
            if let Err(err) = painted {
                log::debug!("shimmer paint failed: {err:#}");
            }
        },
    )
    .size_full()
    .into_any_element()
}

fn visible_shimmer_runs(
    text: &str,
    visible: usize,
    band: f32,
    ink: impl Fn(f32) -> Hsla,
) -> Vec<(Range<usize>, Hsla)> {
    let mut runs = shimmer_runs(&text[..visible], band, &ink);
    if visible < text.len() {
        runs.push((visible..text.len(), ink(0.0)));
    }
    runs
}

/// Each grapheme of `text` lit by how near it sits to `band` (0 at the
/// first, 1 at the last). Consecutive unlit graphemes merge into a single run.
fn shimmer_runs(text: &str, band: f32, ink: impl Fn(f32) -> Hsla) -> Vec<(Range<usize>, Hsla)> {
    let mut out: Vec<(Range<usize>, Hsla)> = Vec::new();
    let mut unlit_start: Option<usize> = None;
    let dim = ink(0.0);

    let mut push_span = |range: Range<usize>, lit: f32| {
        if lit <= 0.0 {
            if unlit_start.is_none() {
                unlit_start = Some(range.start);
            }
        } else {
            if let Some(start) = unlit_start.take() {
                out.push((start..range.start, dim));
            }
            out.push((range, ink(lit)));
        }
    };

    if text.is_ascii() {
        let len = text.len();
        let last = len.saturating_sub(1).max(1) as f32;
        for ix in 0..len {
            let x = ix as f32 / last;
            let lit = (1.0 - (x - band).abs() / 0.25).max(0.0);
            push_span(ix..ix + 1, lit);
        }
        if let Some(start) = unlit_start {
            out.push((start..len, dim));
        }
        return out;
    }

    let spans: Vec<Range<usize>> = text
        .grapheme_indices(true)
        .map(|(start, grapheme)| start..start + grapheme.len())
        .collect();
    let last = spans.len().saturating_sub(1).max(1) as f32;
    for (ix, span) in spans.into_iter().enumerate() {
        let x = ix as f32 / last;
        let lit = (1.0 - (x - band).abs() / 0.25).max(0.0);
        push_span(span, lit);
    }
    if let Some(start) = unlit_start {
        out.push((start..text.len(), dim));
    }
    out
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
    fn sidebar_sweep_ignores_clipped_text_and_rests_between_passes() {
        let band = |ms| sidebar_band(Duration::from_millis(ms));
        assert_eq!(band(0), -0.25);
        assert!((band(1350) - 0.5).abs() < 1e-6);
        assert_eq!(band(2700), 1.25);
        assert_eq!(band(3499), 1.25);
        assert_eq!(band(3500), band(0));
        let ink = |lit| gpui::hsla(0.0, 0.0, lit, 1.0);
        let prefix = "mở📄";
        let long = format!("{prefix} thêm nội dung bị ẩn");
        let short = visible_shimmer_runs(prefix, prefix.len(), band(1350), ink);
        let clipped = visible_shimmer_runs(&long, prefix.len(), band(1350), ink);
        assert_eq!(short, clipped[..short.len()]);
        assert_eq!(clipped.last(), Some(&(prefix.len()..long.len(), ink(0.0))));
    }

    #[test]
    fn the_band_lights_the_graphemes_near_it() {
        // "ab👍" is three graphemes: the band on the middle one.
        let runs = shimmer_runs("ab👍", 0.5, |lit| gpui::hsla(0.0, 0.0, lit, 1.0));
        let lit: Vec<f32> = runs.iter().map(|(_, color)| color.l).collect();
        assert_eq!(
            runs.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(),
            [0..1, 1..2, 2..6]
        );
        assert_eq!(lit, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn unlit_graphemes_merge_into_one_run() {
        let runs = shimmer_runs("abcdef", 1.0, |lit| gpui::hsla(0.0, 0.0, lit, 1.0));
        // Only the last characters near 1.0 are lit; the unlit prefix merges.
        assert_eq!(runs[0].0.start, 0);
        assert!(runs[0].0.end > 1);
        assert_eq!(runs[0].1.l, 0.0);
        assert_eq!(runs.last().unwrap().0.end, 6);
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
