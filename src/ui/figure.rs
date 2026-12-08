//! A bot's Forge Visor figure on screen (`bots/figure.rs` composes it as
//! resolution-independent vector primitives): one GPUI `canvas` painting
//! anti-aliased rounded quads, circles, strokes and polygons. A figure that
//! moves is a busy mark (`ui/marks.rs`), stepped by the app's clock; one that
//! holds still is drawn once.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Styled, Window, canvas,
    fill, point,
};

use crate::bots::figure::{self, BLINK_EDGES, Figure, Frame, Mood, Phases, VisorOp};
use crate::ui::scale::px;
use crate::ui::spinner;

/// The hover beat while it works and the spire's gentle sway.
const BEAT: Duration = Duration::from_millis(1200);
/// The voice bar pulse while it works.
const TALK: Duration = Duration::from_millis(600);
/// The blink's cycle.
const BLINK: Duration = Duration::from_millis(5200);
/// A slow breath at rest and the marks' two places.
const BREATH: Duration = Duration::from_millis(3600);
/// The eyes' glance while it works: four places.
const GLANCE: Duration = Duration::from_millis(4800);
/// Smaller than this, floating marks around a figure would crowd neighbours;
/// its mood shows in its visor alone.
const MARKS_FROM: f32 = 16.0;

/// How a figure looks: its mood, and how it moves in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub mood: Mood,
    /// It breathes and blinks at rest: the greeting, the settings face.
    pub lively: bool,
    /// Its blink's place in the cycle, so figures side by side do not
    /// blink together.
    pub offset_ms: u64,
    /// Its mood lasts until then and becomes the other (a finished turn's
    /// sparks).
    pub until: Option<(Instant, Mood)>,
}

/// A stable offset into the blink's cycle for `seed`.
fn blink_offset(seed: &str) -> u64 {
    let hash = seed.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    u64::from(hash) % BLINK.as_millis() as u64
}

impl Look {
    /// `mood`, held still at rest.
    pub fn new(mood: Mood, seed: &str) -> Self {
        Self {
            mood,
            lively: false,
            offset_ms: blink_offset(seed),
            until: None,
        }
    }

    /// Breathing and blinking at rest.
    pub fn lively(self) -> Self {
        Self {
            lively: true,
            ..self
        }
    }

    /// Its mood now: the one it changes to once `until` has passed.
    fn mood_at(self, now: Instant) -> Mood {
        match self.until {
            Some((until, after)) if now >= until => after,
            _ => self.mood,
        }
    }

    /// Whether it changes with no agent running: what the app's clock wakes
    /// for.
    pub fn moves_at_rest(self) -> bool {
        self.lively
            || self.until.is_some()
            || matches!(self.mood_at(Instant::now()), Mood::NeedsYou | Mood::Done)
    }

    /// How long until it next changes (`start_clock` wakes then).
    pub fn next_change(self) -> Duration {
        let now = Instant::now();
        let mood = self.mood_at(now);
        let mut next = Duration::from_secs(60);
        if let Some((until, _)) = self.until.filter(|(until, _)| *until > now) {
            next = next.min(until - now + Duration::from_millis(1));
        }
        if self.lively || matches!(mood, Mood::NeedsYou | Mood::Working) {
            let offset = Duration::from_millis(self.offset_ms);
            next = next.min(spinner::until_edge(BLINK, offset, &BLINK_EDGES));
        }
        if self.lively || mood == Mood::NeedsYou {
            next = next.min(spinner::until_step(BREATH / 2));
        }
        if mood == Mood::Done {
            next = next.min(spinner::until_step(BEAT / 2));
        }
        next
    }

    /// The frame it is on now, by the app's clock; held still while the
    /// system asks for less motion.
    fn frame(self, marks: bool, cx: &App) -> Frame {
        let mood = self.mood_at(Instant::now());
        if spinner::still(cx) {
            return Frame::still(mood, marks);
        }
        let phases = Phases {
            beat: spinner::cycle(BEAT),
            talk: spinner::cycle(TALK),
            blink: spinner::cycle_offset(BLINK, Duration::from_millis(self.offset_ms)),
            breath: spinner::cycle(BREATH),
            glance: spinner::cycle(GLANCE),
        };
        Frame::at(mood, self.lively, phases, marks)
    }

    /// Whether it ever moves: one that does not is drawn once, not as a
    /// mark the clock steps.
    fn moves(self) -> bool {
        self.mood == Mood::Working || self.moves_at_rest()
    }
}

fn paint_ops(ops: &[VisorOp], bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let span = bounds.size.width;
    let ox = bounds.origin.x;
    let oy = bounds.origin.y;
    let pt = |x: f32, y: f32| -> Point<Pixels> { point(ox + span * x, oy + span * y) };

    for op in ops {
        match op {
            VisorOp::RoundRect {
                x,
                y,
                w,
                h,
                r,
                tone,
            } => {
                let c = figure::tone_color(*tone, color);
                window.paint_quad(
                    fill(Bounds::from_corners(pt(*x, *y), pt(*x + *w, *y + *h)), c)
                        .corner_radii(span * *r),
                );
            }
            VisorOp::Circle { cx, cy, r, tone } => {
                let c = figure::tone_color(*tone, color);
                let radius = span * *r;
                window.paint_quad(
                    fill(
                        Bounds::from_corners(pt(*cx - *r, *cy - *r), pt(*cx + *r, *cy + *r)),
                        c,
                    )
                    .corner_radii(radius),
                );
            }
            VisorOp::Stroke {
                points,
                width,
                tone,
            } if points.len() >= 2 => {
                let c = figure::tone_color(*tone, color);
                let stroke_w = (span * *width).max(px(1.0));
                if points.len() == 2 {
                    let a = pt(points[0].0, points[0].1);
                    let b = pt(points[1].0, points[1].1);
                    let half = stroke_w * 0.5;
                    if (f32::from(a.y) - f32::from(b.y)).abs() < 0.01 {
                        let min_x = a.x.min(b.x) - half;
                        let max_x = a.x.max(b.x) + half;
                        let bounds = Bounds::from_corners(
                            gpui::point(min_x, a.y - half),
                            gpui::point(max_x, a.y + half),
                        );
                        window.paint_quad(fill(bounds, c).corner_radii(half));
                        continue;
                    }
                    if (f32::from(a.x) - f32::from(b.x)).abs() < 0.01 {
                        let min_y = a.y.min(b.y) - half;
                        let max_y = a.y.max(b.y) + half;
                        let bounds = Bounds::from_corners(
                            gpui::point(a.x - half, min_y),
                            gpui::point(a.x + half, max_y),
                        );
                        window.paint_quad(fill(bounds, c).corner_radii(half));
                        continue;
                    }
                }
                let mut builder = PathBuilder::stroke(stroke_w);
                builder.move_to(pt(points[0].0, points[0].1));
                for &(x, y) in &points[1..] {
                    builder.line_to(pt(x, y));
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, c);
                }
            }
            VisorOp::Polygon { points, tone } if points.len() >= 3 => {
                let c = figure::tone_color(*tone, color);
                let mut builder = PathBuilder::fill();
                builder.move_to(pt(points[0].0, points[0].1));
                for &(x, y) in &points[1..] {
                    builder.line_to(pt(x, y));
                }
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, c);
                }
            }
            _ => {}
        }
    }
}

/// `figure` in `frame`, `size` wide: its floating marks reach outside that box.
fn painted(figure: Figure, frame: Frame, size: f32, color: Hsla) -> AnyElement {
    let ops = figure::compose_visor(figure, frame);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            paint_ops(&ops, bounds, color, window);
        },
    )
    .flex_none()
    .size(px(size))
    .into_any_element()
}

/// `figure` standing still and idle, `size` wide: where a bot signs a
/// turn, lists, pickers.
pub fn figure_still(figure: Figure, size: f32, color: Hsla) -> AnyElement {
    painted(figure, Frame::still(Mood::Idle, false), size, color)
}

/// `figure` in `look`, `size` wide, moving by the app's clock while its
/// look moves.
pub fn figure_view(figure: Figure, size: f32, color: Hsla, look: Look, cx: &App) -> AnyElement {
    let marks = size >= MARKS_FROM;
    if !look.moves() {
        return painted(figure, look.frame(marks, cx), size, color);
    }
    if look.mood == Mood::Working {
        crate::ui::marks::mark(
            move |cx| painted(figure, look.frame(marks, cx), size, color),
            cx,
        )
    } else {
        crate::ui::marks::idle_mark(
            move |cx| painted(figure, look.frame(marks, cx), size, color),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_figure_moves_at_rest_only_when_it_has_something_to_show() {
        assert!(!Look::new(Mood::Idle, "a").moves_at_rest());
        assert!(!Look::new(Mood::Asleep, "a").moves_at_rest());
        assert!(!Look::new(Mood::Failed, "a").moves());
        assert!(Look::new(Mood::Working, "a").moves());
        assert!(Look::new(Mood::NeedsYou, "a").moves_at_rest());
        assert!(Look::new(Mood::Idle, "a").lively().moves_at_rest());
        let done = Look {
            until: Some((Instant::now() + Duration::from_secs(2), Mood::Idle)),
            ..Look::new(Mood::Done, "a")
        };
        assert!(done.moves_at_rest());
        assert!(done.next_change() <= BEAT / 2 + Duration::from_millis(1));
    }

    #[test]
    fn a_passing_mood_gives_way_to_the_next() {
        let now = Instant::now();
        let done = Look {
            until: Some((now, Mood::Asleep)),
            ..Look::new(Mood::Done, "a")
        };
        assert_eq!(done.mood_at(now), Mood::Asleep);
        assert_eq!(done.mood_at(now - Duration::from_millis(1)), Mood::Done);
    }

    #[test]
    fn figures_side_by_side_blink_at_their_own_time() {
        assert_ne!(blink_offset("bot-1"), blink_offset("bot-2"));
        assert!(blink_offset("bot-1") < BLINK.as_millis() as u64);
    }
}
