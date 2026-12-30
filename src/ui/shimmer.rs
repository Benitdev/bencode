//! A band of light sweeping the label of something at work. The app's clock
//! steps it like every busy mark (`ui/spinner.rs`): Kit's `ShimmerText` asks
//! for every display frame for as long as an agent runs anywhere.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use bencode_ui::theme::{ActiveTheme, Mix};
use gpui::{
    AnyElement, App, Bounds, DecorationRun, Font, Hsla, IntoElement, LineLayout, ParentElement,
    Pixels, Styled, TextAlign, TextRun, Window, canvas, div,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::ui::spinner::{self, cycle, cycle_at, still};

/// One sweep.
const SHIMMER: Duration = Duration::from_millis(1800);

/// bencode-ui `ShimmerText`: a band of light sweeping `text` while it waits, a
/// busy mark (`ui/marks.rs`).
pub(super) fn shimmer_text(text: impl Into<gpui::SharedString>, cx: &App) -> AnyElement {
    shimmer_label(text.into(), false, cx)
}

/// The slower sweep of the navigator's labels, resting between passes.
pub(super) fn sidebar_shimmer(text: impl Into<gpui::SharedString>, cx: &App) -> AnyElement {
    shimmer_label(text.into(), true, cx)
}

fn shimmer_label(text: gpui::SharedString, sidebar: bool, cx: &App) -> AnyElement {
    let label = |color| {
        div()
            .whitespace_nowrap()
            .text_color(color)
            .child(text.clone())
            .into_any_element()
    };
    if still(cx) {
        return label(cx.theme().colors.fg_subtle);
    }
    let measured = label(gpui::transparent_black());
    let text = text.clone();
    crate::ui::marks::mark_over(measured, move |cx| {
        shimmer_overlay(text.clone(), sidebar, cx)
    })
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
        sidebar_band(spinner::elapsed())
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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext};

    struct Label;

    impl Render for Label {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().child(shimmer_text("Working", cx))
        }
    }

    #[gpui::test]
    fn the_apps_clock_steps_a_label(cx: &mut TestAppContext) {
        cx.update(bencode_ui::init_for_tests);
        let (label, cx) = cx.add_window_view(|_, _| Label);
        crate::ui::marks::begin_shell_frame(label.entity_id());
        label.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(crate::ui::marks::has_busy());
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
}
