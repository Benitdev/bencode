//! Forge ember orbit layer (`RunnerLayer`): while a visible thread runs,
//! an ember circles its composer's border in the project's colour. Each
//! thread's ember dissolves when its turn finishes.
//!
//! `RunnerLayer` is a sibling view beside the app in `WindowRoot`, so its
//! per-frame redraws never invalidate the app or any cached region.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::rc::Rc;
use std::time::{Duration, Instant};

use bencode_ui::theme::ActiveTheme;
use gpui::{
    App, Bounds, Context, Edges, EntityId, Hsla, IntoElement, Pixels, Point, Render, Styled,
    WeakEntity, Window, canvas, deferred, fill, point, quad,
};

use crate::app::BenCodeApp;
use crate::ui::scale::px;
use crate::ui::spinner;

use super::COMPOSER_RADIUS;
use super::runner::{
    EXIT_MS, Rect, Spark, exit_head_intensity, next_spark_delay, perimeter_length,
    sample_perimeter, scale_dist, spawn_spark, step_orbit, step_sparks, tail_length,
};

/// Frames longer than this (a stall, an inactive window) clamp to this.
const MAX_STEP_MS: f32 = 48.0;
/// Spacing between GPU-batched tail dots along the perimeter in px.
const TAIL_STEP_PX: f32 = 2.6;
/// Upper bound on tail dot count to keep per-frame quad count bounded.
const MAX_TAIL_DOTS: usize = 64;
/// Sparks emitted in the turn-complete dissolve burst.
const EXIT_SPARKS: usize = 8;

/// The boxes measured by the visible regions. Cached regions keep their
/// measurements until they redraw or leave the layout.
#[derive(Clone, Default)]
pub struct RunnerGeometry(Rc<RefCell<HashMap<String, Track>>>);

#[derive(Clone, Copy)]
struct Track {
    owner: EntityId,
    bounds: Rect,
    color: Hsla,
}

fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        left: crate::ui::scale::logical(bounds.origin.x),
        top: crate::ui::scale::logical(bounds.origin.y),
        right: crate::ui::scale::logical(bounds.origin.x + bounds.size.width),
        bottom: crate::ui::scale::logical(bounds.origin.y + bounds.size.height),
    }
}

impl RunnerGeometry {
    pub(crate) fn clear_region(&self, owner: EntityId) {
        self.0.borrow_mut().retain(|_, track| track.owner != owner);
    }

    pub(super) fn measure(&self, session_id: String, color: Hsla) -> impl IntoElement + use<> {
        let tracks = self.0.clone();
        canvas(
            move |bounds, window, _| {
                let bounds = rect(bounds);
                if bounds.width() > 2.0 && bounds.height() > 2.0 {
                    tracks.borrow_mut().insert(
                        session_id,
                        Track {
                            owner: window.current_view(),
                            bounds,
                            color,
                        },
                    );
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }
}

/// One run, from a turn's start until the exit sparks have faded.
struct Comet {
    last: Instant,
    /// Clockwise arc-length around the composer's inset border perimeter.
    dist: f32,
    perimeter: f32,
    sparks: Vec<Spark>,
    next_spark_at: Instant,
    exit_at: Option<Instant>,
    seed: u64,
}

impl Comet {
    fn new(now: Instant) -> Self {
        let seed = RandomState::new().hash_one(now) | 1;
        let mut comet = Self {
            last: now,
            dist: 0.0,
            perimeter: 0.0,
            sparks: Vec::new(),
            next_spark_at: now,
            exit_at: None,
            seed,
        };
        let delay = next_spark_delay(comet.random());
        comet.next_spark_at = now + ms(delay);
        comet
    }

    /// xorshift64, in `0..1`.
    fn random(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 40) as f32 / (1u64 << 24) as f32
    }

    fn emit_sparks(&mut self, w: f32, h: f32, r: f32, count: usize, burst: bool) {
        let pt = sample_perimeter(self.dist, w, h, r);
        for _ in 0..count {
            let mut draws = [
                self.random(),
                self.random(),
                self.random(),
                self.random(),
                self.random(),
            ]
            .into_iter();
            self.sparks
                .push(spawn_spark(pt, burst, || draws.next().unwrap_or(0.5)));
        }
    }

    /// Advances one frame. Returns `false` once the exit burst has finished.
    fn step(&mut self, now: Instant, busy: bool, track: Rect) -> bool {
        let dt = ((now - self.last).as_secs_f32() * 1000.0).min(MAX_STEP_MS);
        self.last = now;
        let (bw, bh, br) = border_box(track);
        let next_perimeter = perimeter_length(bw, bh, br);
        if self.perimeter > 0.0 && (self.perimeter - next_perimeter).abs() > 0.5 {
            self.dist = scale_dist(self.dist, self.perimeter, next_perimeter);
        }
        self.perimeter = next_perimeter;

        step_sparks(&mut self.sparks, dt);

        if busy {
            self.exit_at = None;
            self.dist = step_orbit(self.dist, dt, next_perimeter);
            if now >= self.next_spark_at {
                self.emit_sparks(bw, bh, br, 1, false);
                let delay = next_spark_delay(self.random());
                self.next_spark_at = now + ms(delay);
            }
            true
        } else {
            let exit_at = match self.exit_at {
                Some(at) => at,
                None => {
                    self.emit_sparks(bw, bh, br, EXIT_SPARKS, true);
                    self.exit_at = Some(now);
                    now
                }
            };
            // Glide slightly while fading out so the tail dissolves cleanly.
            self.dist = step_orbit(self.dist, dt * 0.45, next_perimeter);
            let elapsed = since(exit_at, now);
            elapsed < EXIT_MS || !self.sparks.is_empty()
        }
    }
}

/// The 1px border centreline of `track`: inset by 0.5px on every side so the
/// orbiting comet sits dead-centre on the composer's rounded border.
fn border_box(track: Rect) -> (f32, f32, f32) {
    let w = (track.width() - 1.0).max(1.0);
    let h = (track.height() - 1.0).max(1.0);
    let r = (COMPOSER_RADIUS - 0.5).clamp(1.0, w.min(h) * 0.5);
    (w, h, r)
}

fn ms(value: f32) -> Duration {
    Duration::from_secs_f32(value / 1000.0)
}

fn since(at: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32() * 1000.0
}

fn paint_dot(center: Point<Pixels>, radius: f32, color: Hsla, window: &mut Window) {
    if radius <= 0.05 || color.a <= 0.005 {
        return;
    }
    let r = px(radius);
    window.paint_quad(
        fill(
            Bounds::from_corners(
                point(center.x - r, center.y - r),
                point(center.x + r, center.y + r),
            ),
            color,
        )
        .corner_radii(r),
    );
}

fn paint_comet(track: Track, comet: Option<&Comet>, dark: bool, now: Instant, window: &mut Window) {
    let (bw, bh, br) = border_box(track.bounds);
    let color = track.color;
    // The border centreline is half a pixel inside the measured composer.
    let to_pt = |bx: f32, by: f32| -> Point<Pixels> {
        point(
            px(track.bounds.left + 0.5 + bx),
            px(track.bounds.top + 0.5 + by),
        )
    };

    let (bloom_color, bright_color, core_color) = if dark {
        (
            Hsla {
                h: color.h,
                s: (color.s * 1.08).min(1.0),
                l: color.l.clamp(0.54, 0.68),
                a: 1.0,
            },
            Hsla {
                h: color.h,
                s: (color.s * 1.05).min(1.0),
                l: color.l.clamp(0.68, 0.82),
                a: 1.0,
            },
            Hsla {
                h: color.h,
                s: 0.25,
                l: 0.97,
                a: 1.0,
            },
        )
    } else {
        (
            Hsla {
                h: color.h,
                s: (color.s * 0.95).min(1.0),
                l: color.l.clamp(0.42, 0.56),
                a: 1.0,
            },
            Hsla {
                h: color.h,
                s: (color.s * 1.0).min(1.0),
                l: color.l.clamp(0.46, 0.60),
                a: 1.0,
            },
            Hsla {
                h: color.h,
                s: 0.35,
                l: 0.92,
                a: 1.0,
            },
        )
    };

    // Reduced motion: calm luminous accent glow hugging all four rounded edges
    // (single bordered quad, zero path tessellation).
    let Some(comet) = comet else {
        let box_bounds = Bounds::from_corners(to_pt(0.0, 0.0), to_pt(bw, bh));
        window.paint_quad(quad(
            box_bounds,
            px(br),
            Hsla::transparent_black(),
            Edges::all(px(1.5)),
            bright_color.opacity(0.55),
            gpui::BorderStyle::Solid,
        ));
        return;
    };

    let head_intensity = comet
        .exit_at
        .map_or(1.0, |at| exit_head_intensity(since(at, now)));
    let tail_len = tail_length(comet.perimeter) * head_intensity;

    // 1. Curved luminous comet tail hugging all four edges and rounded corners,
    // painted strictly as GPU-batched rounded quads (no per-frame CPU path tessellation).
    if tail_len > 1.0 && head_intensity > 0.01 {
        let steps = ((tail_len / TAIL_STEP_PX).ceil() as usize).clamp(8, MAX_TAIL_DOTS);
        for i in 0..steps {
            // i = 0 is the faint tail tip, i = steps - 1 sits just behind the head.
            let frac = (i + 1) as f32 / steps as f32;
            let d = comet.dist - (1.0 - frac) * tail_len;
            let p = sample_perimeter(d, bw, bh, br);
            let pt = to_pt(p.x, p.y);
            let fade = frac * frac * head_intensity;

            // Soft outer bloom on every second sample (radii overlap cleanly).
            if i % 2 == 0 {
                paint_dot(
                    pt,
                    1.4 + frac * 3.0,
                    bloom_color.opacity(fade * 0.14),
                    window,
                );
            }
            // Crisp glowing filament directly on the composer border.
            paint_dot(
                pt,
                0.55 + frac * 1.15,
                bright_color.opacity(fade * 0.82),
                window,
            );
        }
    }

    // 2. Radiant ember head (soft bloom + bright jewel + white-hot core).
    if head_intensity > 0.01 {
        let head = sample_perimeter(comet.dist, bw, bh, br);
        let head_pt = to_pt(head.x, head.y);
        let k = head_intensity;
        paint_dot(
            head_pt,
            9.0 * (0.7 + 0.3 * k),
            bloom_color.opacity(0.16 * k),
            window,
        );
        paint_dot(
            head_pt,
            5.0 * (0.75 + 0.25 * k),
            bright_color.opacity(0.42 * k),
            window,
        );
        paint_dot(head_pt, 2.6, bright_color.opacity(0.96 * k), window);
        paint_dot(head_pt, 1.3, core_color.opacity(k), window);
    }

    // 3. Outward floating ember sparks.
    for spark in &comet.sparks {
        let a = spark.alpha();
        if a <= 0.01 {
            continue;
        }
        let pt = to_pt(spark.x, spark.y);
        paint_dot(pt, spark.size * 2.1, bloom_color.opacity(a * 0.26), window);
        paint_dot(pt, spark.size, bright_color.opacity(a * 0.92), window);
        paint_dot(pt, spark.size * 0.45, core_color.opacity(a * 0.85), window);
    }
}

/// Steps and paints the visible comets after their regions have laid out.
fn paint_runners(
    app: &BenCodeApp,
    comets: &mut HashMap<String, Comet>,
    window: &mut Window,
    cx: &App,
) {
    let tracks = app.runner_geometry.0.borrow();
    let now = Instant::now();
    let dark = cx.theme().is_dark();
    let still = spinner::still(cx);
    if still {
        comets.clear();
    } else {
        comets.retain(|id, _| tracks.contains_key(id));
    }

    let mut animating = false;
    for (id, &track) in tracks.iter() {
        let busy = app.is_agent_running_in(id);
        if still {
            if busy {
                paint_comet(track, None, dark, now, window);
            }
            continue;
        }
        if busy && !comets.contains_key(id) {
            comets.insert(id.clone(), Comet::new(now));
        }
        if let Some(comet) = comets.get_mut(id) {
            if comet.step(now, busy, track.bounds) {
                paint_comet(track, Some(comet), dark, now, window);
                animating = true;
            } else {
                comets.remove(id);
            }
        }
    }
    if animating && window.is_window_active() {
        window.request_animation_frame();
    }
}

/// The shared animation view beside the app shell. One frame request
/// advances every visible comet while the cached regions reuse their paint.
pub struct RunnerLayer {
    app: WeakEntity<BenCodeApp>,
    comets: Rc<RefCell<HashMap<String, Comet>>>,
}

impl RunnerLayer {
    pub fn new(app: WeakEntity<BenCodeApp>) -> Self {
        Self {
            app,
            comets: Default::default(),
        }
    }
}

impl Render for RunnerLayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draw = self.app.upgrade().is_some_and(|app| {
            let app = app.read(cx);
            !app.composer_mascot_off && (app.is_agent_running() || !self.comets.borrow().is_empty())
        });
        if !draw {
            self.comets.borrow_mut().clear();
            return gpui::Empty.into_any_element();
        }

        let app = self.app.clone();
        let comets = self.comets.clone();
        // Priority 0, the lowest: deferred draws paint by priority, ties in
        // the order they were made, and this layer comes before the app in
        // `WindowRoot`. So the ember paints over the regions but under every
        // dialog (`Backdrop` raises at 0), menu and popover.
        deferred(
            canvas(
                |_, _, _| (),
                move |_, (), window, cx| {
                    if let Some(app) = app.upgrade() {
                        paint_runners(app.read(cx), &mut comets.borrow_mut(), window, cx);
                    }
                },
            )
            .absolute()
            .size_full(),
        )
        .with_priority(0)
        .into_any_element()
    }
}
