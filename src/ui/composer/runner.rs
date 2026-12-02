//! Forge ember comet physics for the composer's running indicator: while a
//! turn runs, a luminous ember glides along the composer's top rim in the
//! project's colour, easing smoothly into each corner, arcing gracefully over
//! the "Jump to latest" chevron, trailing a glowing ribbon and shedding tiny
//! rising sparks before dissolving in a gentle burst when the turn finishes.
//! All pure; times are in ms, heights in px above the rim, x in px along the
//! track.

use std::f32::consts::PI;

pub const TRACK_INSET: f32 = 12.0;
pub const CRUISE_SPEED_PX: f32 = 175.0;
const EDGE_EASE_PX: f32 = 42.0;
const EDGE_MIN_FACTOR: f32 = 0.28;

const ARC_LEAD: f32 = 22.0;
const ARC_CLEARANCE: f32 = 10.0;
const ARC_MIN: f32 = 24.0;

pub const TRAIL_LEN: usize = 20;
pub const TRAIL_SAMPLE_MS: f32 = 12.0;
pub const SPARK_GAP_MS: (f32, f32) = (95.0, 210.0);
pub const EXIT_MS: f32 = 460.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    Right,
    Left,
}

impl Facing {
    pub fn sign(self) -> f32 {
        match self {
            Self::Right => 1.0,
            Self::Left => -1.0,
        }
    }
}

/// A hurdle on the rim (the "Jump to latest" chevron), in track coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obstacle {
    pub left: f32,
    pub right: f32,
    /// Peak height of the smooth arc above the rim.
    pub height: f32,
}

/// A rectangle in window logical coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub fn width(&self) -> f32 {
        self.right - self.left
    }
}

/// One sampled point of the comet's glowing tail, in track-local coordinates
/// (`x` from `track.left`, `y` above `track.top`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrailPoint {
    pub x: f32,
    pub y: f32,
}

/// One rising ember spark shed from the comet or emitted on turn-around / exit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spark {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub age_ms: f32,
    pub life_ms: f32,
    pub size: f32,
}

impl Spark {
    /// Remaining brightness in `0..=1`, peaking immediately and easing out.
    pub fn alpha(&self) -> f32 {
        if self.life_ms <= 0.0 || self.age_ms >= self.life_ms {
            return 0.0;
        }
        let remain = (1.0 - self.age_ms / self.life_ms).clamp(0.0, 1.0);
        remain * remain
    }
}

/// The inner track length inside the composer's rounded corner insets.
pub fn inner_width(width: f32) -> f32 {
    (width - TRACK_INSET * 2.0).max(0.0)
}

/// Smooth speed factor in `EDGE_MIN_FACTOR..=1.0`, easing near both ends so
/// the comet decelerates gently into each corner before reversing.
pub fn edge_speed_factor(along: f32, track: f32) -> f32 {
    if track <= 0.0 {
        return 1.0;
    }
    let dist = along.min(track - along).max(0.0);
    let zone = EDGE_EASE_PX.min(track * 0.4);
    if zone <= f32::EPSILON || dist >= zone {
        return 1.0;
    }
    let u = (dist / zone).clamp(0.0, 1.0);
    // Smoothstep ease-out toward the edge.
    let smooth = u * u * (3.0 - 2.0 * u);
    EDGE_MIN_FACTOR + (1.0 - EDGE_MIN_FACTOR) * smooth
}

/// Advances the comet along the track; returns `(next_along, next_facing, turned)`.
pub fn step_along(along: f32, facing: Facing, dt_ms: f32, track: f32) -> (f32, Facing, bool) {
    if track <= 0.0 {
        return (0.0, Facing::Right, false);
    }
    let speed = CRUISE_SPEED_PX * edge_speed_factor(along, track);
    let next = along + facing.sign() * speed * dt_ms / 1000.0;
    if next >= track {
        (track, Facing::Left, true)
    } else if next <= 0.0 {
        (0.0, Facing::Right, true)
    } else {
        (next, facing, false)
    }
}

/// Smooth `sin²(πt)` bell arc over `obstacle` so liftoff and landing have zero
/// slope and the glowing comet tail bends without a kink.
pub fn arc_height(x: f32, obstacle: Option<&Obstacle>) -> f32 {
    let Some(o) = obstacle else {
        return 0.0;
    };
    let (start, end) = (o.left - ARC_LEAD, o.right + ARC_LEAD);
    if end <= start || x <= start || x >= end {
        return 0.0;
    }
    let t = (x - start) / (end - start);
    let s = (t * PI).sin();
    s * s * o.height
}

/// Current head position `(x, y)` in track-local coordinates.
pub fn head_position(along: f32, width: f32, obstacle: Option<&Obstacle>) -> (f32, f32) {
    let x = TRACK_INSET + along.clamp(0.0, inner_width(width));
    (x, arc_height(x, obstacle))
}

/// Preserves relative horizontal position when the composer resizes.
pub fn scale_track_x(x: f32, from: f32, to: f32) -> f32 {
    if from <= 0.0 { 0.0 } else { x * to / from }
}

/// Next delay in ms before shedding an ambient rising ember spark.
pub fn next_spark_delay(random: f32) -> f32 {
    let (min, max) = SPARK_GAP_MS;
    min + random.clamp(0.0, 1.0) * (max - min)
}

/// Creates a floating ember spark at `(x, y)`. `burst` produces wider, livelier
/// velocities for turnarounds and the turn-complete dissolve.
pub fn spawn_spark(
    x: f32,
    y: f32,
    facing: Facing,
    burst: bool,
    mut random: impl FnMut() -> f32,
) -> Spark {
    let (vx, vy, life_ms, size) = if burst {
        let spread = (random() - 0.5) * 68.0;
        let lift = 22.0 + random() * 34.0;
        let life = 300.0 + random() * 240.0;
        let sz = 1.4 + random() * 1.4;
        (spread, lift, life, sz)
    } else {
        // Trails slightly behind the comet's direction of motion as it rises.
        let drift = -facing.sign() * (8.0 + random() * 18.0) + (random() - 0.5) * 14.0;
        let lift = 16.0 + random() * 22.0;
        let life = 340.0 + random() * 260.0;
        let sz = 1.1 + random() * 1.1;
        (drift, lift, life, sz)
    };
    Spark {
        x,
        y,
        vx,
        vy,
        age_ms: 0.0,
        life_ms,
        size,
    }
}

/// Advances all sparks by `dt_ms` (rising with gentle air drag) and removes
/// expired sparks.
pub fn step_sparks(sparks: &mut Vec<Spark>, dt_ms: f32) {
    let dt = dt_ms / 1000.0;
    let drag = (1.0 - 1.6 * dt).max(0.2);
    for spark in sparks.iter_mut() {
        spark.age_ms += dt_ms;
        spark.x += spark.vx * dt;
        spark.y += spark.vy * dt;
        spark.vx *= drag;
        spark.vy *= drag;
    }
    sparks.retain(|spark| spark.age_ms < spark.life_ms);
}

/// Head intensity during the turn-complete dissolve (`0.0..=EXIT_MS`).
pub fn exit_head_intensity(elapsed_ms: f32) -> f32 {
    if elapsed_ms <= 0.0 {
        return 1.0;
    }
    let head_ms = EXIT_MS * 0.45;
    if elapsed_ms >= head_ms {
        return 0.0;
    }
    let t = elapsed_ms / head_ms;
    (1.0 - t) * (1.0 - t)
}

/// A control sitting on the rim (the "Jump to latest" chevron) becomes a
/// smooth arc hurdle.
pub fn obstacle_from_rects(track: &Rect, button: Option<&Rect>) -> Option<Obstacle> {
    let b = button?;
    if b.right <= track.left || b.left >= track.right {
        return None;
    }
    if b.bottom < track.top - 48.0 || b.top > track.top + 12.0 {
        return None;
    }
    Some(Obstacle {
        left: b.left - track.left,
        right: b.right - track.left,
        height: (track.top - b.top + ARC_CLEARANCE).max(ARC_MIN),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comet_turns_cleanly_at_both_ends_and_eases_near_edges() {
        assert!(edge_speed_factor(0.0, 300.0) < 0.5);
        assert!((edge_speed_factor(150.0, 300.0) - 1.0).abs() < 1e-4);
        assert!(edge_speed_factor(300.0, 300.0) < 0.5);

        let (along, facing, turned) = step_along(99.0, Facing::Right, 100.0, 100.0);
        assert_eq!((along, facing, turned), (100.0, Facing::Left, true));

        let (along, facing, turned) = step_along(1.0, Facing::Left, 100.0, 100.0);
        assert_eq!((along, facing, turned), (0.0, Facing::Right, true));

        let (along, facing, turned) = step_along(150.0, Facing::Right, 100.0, 300.0);
        assert!((along - 167.5).abs() < 1e-2 && facing == Facing::Right && !turned);
    }

    #[test]
    fn smooth_arc_peaks_over_chevron_and_lands_at_zero() {
        let hurdle = Obstacle {
            left: 100.0,
            right: 120.0,
            height: 30.0,
        };
        assert_eq!(arc_height(50.0, Some(&hurdle)), 0.0);
        assert!((arc_height(110.0, Some(&hurdle)) - 30.0).abs() < 1e-3);
        assert_eq!(arc_height(160.0, Some(&hurdle)), 0.0);
        // Symmetric on both sides of the peak.
        let left = arc_height(95.0, Some(&hurdle));
        let right = arc_height(125.0, Some(&hurdle));
        assert!((left - right).abs() < 1e-3 && left > 0.0);
    }

    #[test]
    fn sparks_rise_fade_and_expire() {
        let mut draws = [0.5_f32; 8].into_iter();
        let mut sparks = vec![spawn_spark(100.0, 0.0, Facing::Right, false, || {
            draws.next().unwrap_or(0.5)
        })];
        let initial_y = sparks[0].y;
        step_sparks(&mut sparks, 100.0);
        assert_eq!(sparks.len(), 1);
        assert!(sparks[0].y > initial_y);
        assert!(sparks[0].alpha() > 0.0 && sparks[0].alpha() < 1.0);

        step_sparks(&mut sparks, 1_000.0);
        assert!(sparks.is_empty());
    }

    #[test]
    fn exit_intensity_fades_to_zero() {
        assert!((exit_head_intensity(0.0) - 1.0).abs() < 1e-4);
        assert!(exit_head_intensity(EXIT_MS * 0.2) > 0.0);
        assert_eq!(exit_head_intensity(EXIT_MS), 0.0);
    }

    #[test]
    fn obstacle_only_counts_when_near_rim() {
        let track = Rect {
            left: 100.0,
            top: 400.0,
            right: 500.0,
            bottom: 408.0,
        };
        let chevron = Rect {
            left: 290.0,
            top: 374.0,
            right: 318.0,
            bottom: 402.0,
        };
        let o = obstacle_from_rects(&track, Some(&chevron)).expect("hurdle");
        assert_eq!(o.left, 190.0);
        assert_eq!(o.right, 218.0);
        assert!(o.height >= ARC_MIN);

        let far = Rect {
            top: 200.0,
            bottom: 228.0,
            ..chevron
        };
        assert_eq!(obstacle_from_rects(&track, Some(&far)), None);
    }
}
