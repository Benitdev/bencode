//! Forge ember comet layer (`RunnerLayer`): while the focused thread's turn
//! runs, a glowing ember glides along the composer's top rim (or the card
//! stacked on it) in the project's colour, leaving a luminous tapering tail,
//! a soft rim reflection, and tiny rising sparks, arcing smoothly over "Jump
//! to latest" and dissolving cleanly when the turn finishes.
//!
//! `RunnerLayer` is a sibling view beside the app in `WindowRoot`, so its
//! per-frame redraws never invalidate the app or any cached region.

use std::cell::Cell;
use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::rc::Rc;
use std::time::{Duration, Instant};

use bencode_ui::theme::ActiveTheme;
use gpui::{
    AnyElement, App, Bounds, Context, Hsla, IntoElement, ParentElement, PathBuilder, Pixels, Point,
    Render, Styled, WeakEntity, Window, anchored, canvas, deferred, fill, point,
};

use crate::app::BenCodeApp;
use crate::ui::scale::px;
use crate::ui::spinner;

use super::runner::{
    EXIT_MS, Facing, Obstacle, Rect, Spark, TRAIL_LEN, TRAIL_SAMPLE_MS, TrailPoint,
    exit_head_intensity, head_position, inner_width, next_spark_delay, obstacle_from_rects,
    scale_track_x, spawn_spark, step_along, step_sparks,
};

/// Frames longer than this (a stall, an inactive window) clamp to this.
const MAX_STEP_MS: f32 = 48.0;
/// Canvas padding around the composer's top rim so the arc and rising sparks
/// never clip.
const PAD_X: f32 = 16.0;
const PAD_TOP: f32 = 76.0;
const PAD_BOTTOM: f32 = 10.0;
/// Sparks shed when reversing at a corner or dissolving at turn end.
const TURN_SPARKS: usize = 3;
const EXIT_SPARKS: usize = 8;

/// Where the comet glides, measured as the composer is laid out. Each frame
/// takes what the previous layout measured, so a composer that is no longer
/// drawn leaves nothing behind.
#[derive(Clone, Default)]
pub struct RunnerGeometry {
    /// The composer box.
    pub track: Rc<Cell<Option<Rect>>>,
    /// The card stacked on it (question, usage limit, queue), if any.
    pub ledge: Rc<Cell<Option<Rect>>>,
    /// The focused pane's "Jump to latest" chevron, while shown.
    pub chevron: Rc<Cell<Option<Rect>>>,
}

fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        left: crate::ui::scale::logical(bounds.origin.x),
        top: crate::ui::scale::logical(bounds.origin.y),
        right: crate::ui::scale::logical(bounds.origin.x + bounds.size.width),
        bottom: crate::ui::scale::logical(bounds.origin.y + bounds.size.height),
    }
}

/// A zero-cost element writing its bounds into `cell` as it is laid out.
pub fn measure(cell: &Rc<Cell<Option<Rect>>>) -> impl IntoElement {
    let cell = cell.clone();
    canvas(
        move |bounds, _, _| cell.set(Some(rect(bounds))),
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// One run, from a turn's start until the exit sparks have faded.
struct Comet {
    session_id: String,
    color: Hsla,
    last: Instant,
    along: f32,
    facing: Facing,
    width: f32,
    trail: VecDeque<TrailPoint>,
    trail_accum_ms: f32,
    sparks: Vec<Spark>,
    next_spark_at: Instant,
    exit_at: Option<Instant>,
    seed: u64,
}

impl Comet {
    fn new(session_id: String, color: Hsla, now: Instant) -> Self {
        let seed = RandomState::new().hash_one(now) | 1;
        let mut comet = Self {
            session_id,
            color,
            last: now,
            along: 0.0,
            facing: Facing::Right,
            width: 0.0,
            trail: VecDeque::with_capacity(TRAIL_LEN + 1),
            trail_accum_ms: 0.0,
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

    fn emit_sparks(&mut self, x: f32, y: f32, count: usize, burst: bool) {
        let facing = self.facing;
        for _ in 0..count {
            let mut draws = [self.random(), self.random(), self.random(), self.random()].into_iter();
            self.sparks
                .push(spawn_spark(x, y, facing, burst, || draws.next().unwrap_or(0.5)));
        }
    }

    /// Advances one frame. Returns `false` once the exit burst has finished.
    fn step(&mut self, now: Instant, busy: bool, track: Rect, obstacle: Option<Obstacle>) -> bool {
        let dt = ((now - self.last).as_secs_f32() * 1000.0).min(MAX_STEP_MS);
        self.last = now;
        let width = track.width();
        if self.width > 0.0 && (self.width - width).abs() > 0.5 {
            let (from, to) = (inner_width(self.width), inner_width(width));
            self.along = scale_track_x(self.along, from, to);
            for pt in &mut self.trail {
                pt.x = scale_track_x(pt.x, self.width, width);
            }
            for spark in &mut self.sparks {
                spark.x = scale_track_x(spark.x, self.width, width);
            }
        }
        self.width = width;
        let track_len = inner_width(width);

        step_sparks(&mut self.sparks, dt);

        if busy {
            self.exit_at = None;
            let (next_along, next_facing, turned) =
                step_along(self.along, self.facing, dt, track_len);
            self.along = next_along;
            self.facing = next_facing;
            let (hx, hy) = head_position(self.along, width, obstacle.as_ref());

            self.trail_accum_ms += dt;
            if self.trail.is_empty() || self.trail_accum_ms >= TRAIL_SAMPLE_MS {
                self.trail_accum_ms %= TRAIL_SAMPLE_MS;
                self.trail.push_back(TrailPoint { x: hx, y: hy });
                while self.trail.len() > TRAIL_LEN {
                    self.trail.pop_front();
                }
            }

            if turned {
                self.emit_sparks(hx, hy, TURN_SPARKS, true);
            }
            if now >= self.next_spark_at {
                self.emit_sparks(hx, hy, 1, false);
                let delay = next_spark_delay(self.random());
                self.next_spark_at = now + ms(delay);
            }
            true
        } else {
            let exit_at = match self.exit_at {
                Some(at) => at,
                None => {
                    let (hx, hy) = head_position(self.along, width, obstacle.as_ref());
                    self.emit_sparks(hx, hy, EXIT_SPARKS, true);
                    self.exit_at = Some(now);
                    now
                }
            };
            // Let the tail shorten smoothly as the comet dissolves.
            self.trail_accum_ms += dt;
            if self.trail_accum_ms >= TRAIL_SAMPLE_MS {
                self.trail_accum_ms %= TRAIL_SAMPLE_MS;
                self.trail.pop_front();
            }
            let elapsed = since(exit_at, now);
            elapsed < EXIT_MS || !self.sparks.is_empty()
        }
    }
}

fn ms(value: f32) -> Duration {
    Duration::from_secs_f32(value / 1000.0)
}

fn since(at: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32() * 1000.0
}

impl RunnerGeometry {
    /// Forgets the last measurements; called as the app lays out again, so
    /// a composer it no longer draws leaves nothing behind.
    pub fn clear(&self) {
        self.track.set(None);
        self.ledge.set(None);
        self.chevron.set(None);
    }

    /// The track (the stacked card when there is one, else the box) and the
    /// chevron as a hurdle, as the app was last laid out.
    fn current(&self) -> Option<(Rect, Option<Obstacle>)> {
        let (track, ledge, chevron) = (self.track.get(), self.ledge.get(), self.chevron.get());
        let track = ledge
            .filter(|ledge| ledge.width() > 0.0 && ledge.bottom - ledge.top > 1.0)
            .or(track)
            .filter(|track| track.width() > 0.0)?;
        let rim = Rect {
            bottom: track.top + 8.0,
            ..track
        };
        Some((track, obstacle_from_rects(&rim, chevron.as_ref())))
    }
}

/// Snapshot of everything to paint for one frame of the Forge ember comet.
struct PaintSnapshot {
    color: Hsla,
    dark: bool,
    reduced_motion: bool,
    track_width: f32,
    head: (f32, f32),
    head_intensity: f32,
    trail: Vec<TrailPoint>,
    sparks: Vec<Spark>,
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

fn paint_comet(bounds: Bounds<Pixels>, snap: &PaintSnapshot, window: &mut Window) {
    let to_pt = |tx: f32, ty: f32| -> Point<Pixels> {
        point(
            bounds.origin.x + px(PAD_X + tx),
            bounds.origin.y + px(PAD_TOP - ty),
        )
    };

    let (bloom_color, bright_color, core_color) = if snap.dark {
        (
            Hsla {
                h: snap.color.h,
                s: (snap.color.s * 1.08).min(1.0),
                l: snap.color.l.clamp(0.54, 0.68),
                a: 1.0,
            },
            Hsla {
                h: snap.color.h,
                s: (snap.color.s * 1.05).min(1.0),
                l: snap.color.l.clamp(0.68, 0.82),
                a: 1.0,
            },
            Hsla {
                h: snap.color.h,
                s: 0.25,
                l: 0.97,
                a: 1.0,
            },
        )
    } else {
        (
            Hsla {
                h: snap.color.h,
                s: (snap.color.s * 0.95).min(1.0),
                l: snap.color.l.clamp(0.42, 0.56),
                a: 1.0,
            },
            Hsla {
                h: snap.color.h,
                s: (snap.color.s * 1.0).min(1.0),
                l: snap.color.l.clamp(0.46, 0.60),
                a: 1.0,
            },
            Hsla {
                h: snap.color.h,
                s: 0.35,
                l: 0.92,
                a: 1.0,
            },
        )
    };

    // Reduced motion: a calm luminous ember bar resting on the top rim.
    if snap.reduced_motion {
        let span = (snap.track_width * 0.26).clamp(32.0, 96.0);
        let cx = snap.track_width * 0.5;
        let rim_y = bounds.origin.y + px(PAD_TOP);
        for (half_w, half_h, alpha) in [
            (span * 0.65, 2.2, 0.14),
            (span * 0.45, 1.4, 0.32),
            (span * 0.28, 0.9, 0.78),
        ] {
            let left = bounds.origin.x + px(PAD_X + cx - half_w);
            let right = bounds.origin.x + px(PAD_X + cx + half_w);
            window.paint_quad(
                fill(
                    Bounds::from_corners(
                        point(left, rim_y - px(half_h)),
                        point(right, rim_y + px(half_h)),
                    ),
                    bright_color.opacity(alpha),
                )
                .corner_radii(px(half_h)),
            );
        }
        return;
    }

    let (hx, hy) = snap.head;
    let head_pt = to_pt(hx, hy);

    // 1. Soft rim under-glow right along the composer's top edge beneath the comet.
    if snap.head_intensity > 0.01 {
        let lift_fade = (1.0 - hy / 44.0).clamp(0.15, 1.0) * snap.head_intensity;
        let rim_y = bounds.origin.y + px(PAD_TOP);
        let min_x = PAD_X + 8.0;
        let max_x = PAD_X + (snap.track_width - 8.0).max(8.0);
        for (half_w, half_h, alpha) in [(32.0, 2.5, 0.11), (18.0, 1.6, 0.24), (8.0, 1.0, 0.52)] {
            let l = (PAD_X + hx - half_w).max(min_x);
            let r = (PAD_X + hx + half_w).min(max_x);
            if r > l {
                window.paint_quad(
                    fill(
                        Bounds::from_corners(
                            point(bounds.origin.x + px(l), rim_y - px(half_h)),
                            point(bounds.origin.x + px(r), rim_y + px(half_h)),
                        ),
                        bloom_color.opacity(alpha * lift_fade),
                    )
                    .corner_radii(px(half_h)),
                );
            }
        }
    }

    // 2. Tapering glowing comet tail.
    let n = snap.trail.len();
    if n >= 2 {
        let tail_scale = if snap.head_intensity > 0.01 {
            1.0
        } else {
            0.75
        };
        for i in 0..n - 1 {
            let p0 = snap.trail[i];
            let p1 = snap.trail[i + 1];
            // Fraction from tail tip (0.0) to head (1.0).
            let frac = (i + 1) as f32 / n as f32;
            let pt0 = to_pt(p0.x, p0.y);
            let pt1 = to_pt(p1.x, p1.y);

            // Outer soft halo ribbon.
            let halo_w = 1.6 + frac * 5.2;
            let halo_a = frac * frac * 0.24 * tail_scale;
            let mut halo = PathBuilder::stroke(px(halo_w));
            halo.move_to(pt0);
            halo.line_to(pt1);
            if let Ok(built) = halo.build() {
                window.paint_path(built, bloom_color.opacity(halo_a));
            }

            // Crisp luminous inner filament.
            let core_w = 0.7 + frac * 2.1;
            let core_a = frac * frac * 0.88 * tail_scale;
            let mut filament = PathBuilder::stroke(px(core_w));
            filament.move_to(pt0);
            filament.line_to(pt1);
            if let Ok(built) = filament.build() {
                window.paint_path(built, bright_color.opacity(core_a));
            }
        }
    }

    // 3. Radiant ember head (multi-layer bloom + white-hot core).
    if snap.head_intensity > 0.01 {
        let k = snap.head_intensity;
        paint_dot(head_pt, 9.5 * (0.7 + 0.3 * k), bloom_color.opacity(0.16 * k), window);
        paint_dot(head_pt, 5.2 * (0.75 + 0.25 * k), bright_color.opacity(0.42 * k), window);
        paint_dot(head_pt, 2.7, bright_color.opacity(0.96 * k), window);
        paint_dot(head_pt, 1.35, core_color.opacity(k), window);
    }

    // 4. Rising floating ember sparks.
    for spark in &snap.sparks {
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

/// The comet's own view, beside the (cached) app in the window root. Its
/// per-frame redraws re-render only this layer; the app's last frame is
/// reused until the app itself changes.
pub struct RunnerLayer {
    app: WeakEntity<BenCodeApp>,
    comet: Option<Comet>,
    frame: Option<(Rect, Option<Obstacle>)>,
}

impl RunnerLayer {
    pub fn new(app: WeakEntity<BenCodeApp>) -> Self {
        Self {
            app,
            comet: None,
            frame: None,
        }
    }

    /// Steps the ember comet once per frame.
    fn step(&mut self, window: &mut Window, cx: &App) {
        let Some(app) = self.app.upgrade() else {
            self.comet = None;
            return;
        };
        let app = app.read(cx);
        self.frame = app.runner_geometry.current();
        if app.composer_mascot_off {
            self.comet = None;
            return;
        }
        let session = app.selected_session();
        let busy_info = session
            .filter(|s| app.is_agent_running_in(&s.id))
            .map(|s| (s.id.clone(), app.project_color(&s.cwd)));
        let now = Instant::now();

        // A run belongs to one thread; switching threads starts fresh.
        if self
            .comet
            .as_ref()
            .is_some_and(|c| Some(&c.session_id) != app.selected_session_id.as_ref())
        {
            self.comet = None;
        }
        if let Some((_, color)) = &busy_info
            && let Some(comet) = self.comet.as_mut()
        {
            comet.color = *color;
        }
        if self.comet.is_none() {
            let Some((id, color)) = busy_info.clone() else {
                return;
            };
            self.comet = Some(Comet::new(id, color, now));
        }
        let Some((track, obstacle)) = self.frame else {
            window.request_animation_frame();
            return;
        };
        let busy = busy_info.is_some();
        if spinner::still(cx) {
            if !busy {
                self.comet = None;
            }
            return;
        }
        let alive = self
            .comet
            .as_mut()
            .is_some_and(|comet| comet.step(now, busy, track, obstacle));
        if !alive {
            self.comet = None;
            return;
        }
        if window.is_window_active() {
            window.request_animation_frame();
        }
    }

    fn render_comet(&self, cx: &App) -> Option<AnyElement> {
        let comet = self.comet.as_ref()?;
        let (track, obstacle) = self.frame?;
        let now = Instant::now();
        let reduced_motion = spinner::still(cx);
        let head = head_position(comet.along, track.width(), obstacle.as_ref());
        let head_intensity = match comet.exit_at {
            Some(at) => exit_head_intensity(since(at, now)),
            None => 1.0,
        };
        let mut trail: Vec<TrailPoint> = comet.trail.iter().copied().collect();
        if comet.exit_at.is_none() {
            trail.push(TrailPoint {
                x: head.0,
                y: head.1,
            });
        }
        let snap = PaintSnapshot {
            color: comet.color,
            dark: cx.theme().is_dark(),
            reduced_motion,
            track_width: track.width(),
            head,
            head_intensity,
            trail,
            sparks: comet.sparks.clone(),
        };
        let origin_x = track.left - PAD_X;
        let origin_y = track.top - PAD_TOP;
        let width = track.width() + PAD_X * 2.0;
        let height = PAD_TOP + PAD_BOTTOM;

        Some(
            deferred(
                anchored()
                    .position(point(px(origin_x), px(origin_y)))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, _| {
                                paint_comet(bounds, &snap, window);
                            },
                        )
                        .w(px(width))
                        .h(px(height)),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

impl Render for RunnerLayer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step(window, cx);
        self.render_comet(cx)
            .unwrap_or_else(|| gpui::Empty.into_any_element())
    }
}
