//! Forge ember orbit layer (`RunnerLayer`): while the focused thread's turn
//! runs, a glowing ember orbits smoothly clockwise around all four rounded
//! edges of the composer box in the project's colour, leaving a curved
//! luminous tail along the border and shedding tiny outward sparks before
//! dissolving cleanly when the turn finishes.
//!
//! `RunnerLayer` is a sibling view beside the app in `WindowRoot`, so its
//! per-frame redraws never invalidate the app or any cached region.

use std::cell::Cell;
use std::hash::{BuildHasher, RandomState};
use std::rc::Rc;
use std::time::{Duration, Instant};

use bencode_ui::theme::ActiveTheme;
use gpui::{
    AnyElement, App, Bounds, Context, Edges, Hsla, IntoElement, ParentElement, Pixels, Point,
    Render, Styled, WeakEntity, Window, anchored, canvas, deferred, fill, point, quad,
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
/// Canvas padding around all four edges of the composer so bloom and outward
/// sparks never clip.
const PAD: f32 = 18.0;
/// Spacing between GPU-batched tail dots along the perimeter in px.
const TAIL_STEP_PX: f32 = 2.6;
/// Upper bound on tail dot count to keep per-frame quad count bounded.
const MAX_TAIL_DOTS: usize = 64;
/// Sparks emitted in the turn-complete dissolve burst.
const EXIT_SPARKS: usize = 8;

/// Where the comet orbits, measured as the composer is laid out. Each frame
/// takes what the previous layout measured, so a composer that is no longer
/// drawn leaves nothing behind.
#[derive(Clone, Default)]
pub struct RunnerGeometry {
    /// The composer box.
    pub track: Rc<Cell<Option<Rect>>>,
    /// Set while a run waits for a composer to circle: the layer reads the
    /// box before the app lays out, so the box's next measure asks for one
    /// more frame instead of the layer polling for it.
    waiting: Rc<Cell<bool>>,
}

fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        left: crate::ui::scale::logical(bounds.origin.x),
        top: crate::ui::scale::logical(bounds.origin.y),
        right: crate::ui::scale::logical(bounds.origin.x + bounds.size.width),
        bottom: crate::ui::scale::logical(bounds.origin.y + bounds.size.height),
    }
}

/// A zero-cost element writing the composer box into `geometry` as it is
/// laid out, waking the layer once if a run was waiting for it.
pub fn measure(geometry: &RunnerGeometry) -> impl IntoElement {
    let track = geometry.track.clone();
    let waiting = geometry.waiting.clone();
    canvas(
        move |bounds, window, _| {
            track.set(Some(rect(bounds)));
            if waiting.take() {
                // `refresh` is ignored while drawing: ask for it next frame.
                window.on_next_frame(|window, _| window.refresh());
            }
        },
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
    /// Clockwise arc-length around the composer's inset border perimeter.
    dist: f32,
    perimeter: f32,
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

impl RunnerGeometry {
    /// Forgets the last measurements; called as the app lays out again, so
    /// a composer it no longer draws leaves nothing behind.
    pub fn clear(&self) {
        self.track.set(None);
    }

    /// The composer box as the app last laid it out.
    fn current(&self) -> Option<Rect> {
        self.track
            .get()
            .filter(|track| track.width() > 2.0 && track.height() > 2.0)
    }
}

/// Snapshot of everything to paint for one frame of the 4-edge Forge ember.
struct PaintSnapshot {
    color: Hsla,
    dark: bool,
    reduced_motion: bool,
    bw: f32,
    bh: f32,
    br: f32,
    dist: f32,
    head_intensity: f32,
    tail_len: f32,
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
    // Border centreline sits at `(PAD + 0.5, PAD + 0.5)` inside the canvas.
    let to_pt = |bx: f32, by: f32| -> Point<Pixels> {
        point(
            bounds.origin.x + px(PAD + 0.5 + bx),
            bounds.origin.y + px(PAD + 0.5 + by),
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

    // Reduced motion: calm luminous accent glow hugging all four rounded edges
    // (single bordered quad, zero path tessellation).
    if snap.reduced_motion {
        let box_bounds = Bounds::from_corners(to_pt(0.0, 0.0), to_pt(snap.bw, snap.bh));
        window.paint_quad(quad(
            box_bounds,
            px(snap.br),
            Hsla::transparent_black(),
            Edges::all(px(1.5)),
            bright_color.opacity(0.55),
            gpui::BorderStyle::Solid,
        ));
        return;
    }

    // 1. Curved luminous comet tail hugging all four edges and rounded corners,
    // painted strictly as GPU-batched rounded quads (no per-frame CPU path tessellation).
    if snap.tail_len > 1.0 && snap.head_intensity > 0.01 {
        let k = snap.head_intensity;
        let steps = ((snap.tail_len / TAIL_STEP_PX).ceil() as usize).clamp(8, MAX_TAIL_DOTS);
        for i in 0..steps {
            // i = 0 is the faint tail tip, i = steps - 1 sits just behind the head.
            let frac = (i + 1) as f32 / steps as f32;
            let d = snap.dist - (1.0 - frac) * snap.tail_len;
            let p = sample_perimeter(d, snap.bw, snap.bh, snap.br);
            let pt = to_pt(p.x, p.y);
            let fade = frac * frac * k;

            // Soft outer bloom on every second sample (radii overlap cleanly).
            if i % 2 == 0 {
                paint_dot(pt, 1.4 + frac * 3.0, bloom_color.opacity(fade * 0.14), window);
            }
            // Crisp glowing filament directly on the composer border.
            paint_dot(pt, 0.55 + frac * 1.15, bright_color.opacity(fade * 0.82), window);
        }
    }

    // 2. Radiant ember head (soft bloom + bright jewel + white-hot core).
    if snap.head_intensity > 0.01 {
        let head = sample_perimeter(snap.dist, snap.bw, snap.bh, snap.br);
        let head_pt = to_pt(head.x, head.y);
        let k = snap.head_intensity;
        paint_dot(head_pt, 9.0 * (0.7 + 0.3 * k), bloom_color.opacity(0.16 * k), window);
        paint_dot(head_pt, 5.0 * (0.75 + 0.25 * k), bright_color.opacity(0.42 * k), window);
        paint_dot(head_pt, 2.6, bright_color.opacity(0.96 * k), window);
        paint_dot(head_pt, 1.3, core_color.opacity(k), window);
    }

    // 3. Outward floating ember sparks.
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
    frame: Option<Rect>,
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
        let busy = busy_info.is_some();
        // Hidden composer (a Surface or a Bot in view) or Reduce Motion: no
        // frames are drawn for the comet. A finished run has nothing left
        // to fade out along; a running one waits for the box's measure.
        let still = spinner::still(cx);
        let Some(track) = self.frame.filter(|_| !still) else {
            if !busy {
                self.comet = None;
            }
            app.runner_geometry
                .waiting
                .set(busy && self.frame.is_none());
            return;
        };
        let alive = self
            .comet
            .as_mut()
            .is_some_and(|comet| comet.step(now, busy, track));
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
        let track = self.frame?;
        let now = Instant::now();
        let reduced_motion = spinner::still(cx);
        let (bw, bh, br) = border_box(track);
        let perimeter = perimeter_length(bw, bh, br);
        let head_intensity = match comet.exit_at {
            Some(at) => exit_head_intensity(since(at, now)),
            None => 1.0,
        };
        let tail_len = tail_length(perimeter) * head_intensity;
        let snap = PaintSnapshot {
            color: comet.color,
            dark: cx.theme().is_dark(),
            reduced_motion,
            bw,
            bh,
            br,
            dist: comet.dist,
            head_intensity,
            tail_len,
            sparks: comet.sparks.clone(),
        };
        let origin_x = track.left - PAD;
        let origin_y = track.top - PAD;
        let width = track.width() + PAD * 2.0;
        let height = track.height() + PAD * 2.0;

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
