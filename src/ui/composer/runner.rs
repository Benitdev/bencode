//! Forge ember orbit physics for the composer's running indicator: while a
//! turn runs, a luminous ember orbits continuously clockwise around all four
//! rounded edges of the composer box in the project's colour, trailing a
//! smooth curved glow ribbon along the border and shedding tiny outward
//! sparks before dissolving cleanly when the turn finishes.
//! All pure; times are in ms, positions in box-local logical px (`0..=w`,
//! `0..=h`).

use std::f32::consts::{FRAC_PI_2, PI};

/// Constant glide speed along the perimeter in px/s (~5s per lap on a typical
/// 700×110 composer).
const ORBIT_SPEED_PX: f32 = 300.0;
/// Maximum glowing tail arc length in px (capped to a fraction of the
/// perimeter on narrow composers).
const TAIL_MAX_PX: f32 = 170.0;
const TAIL_MAX_SHARE: f32 = 0.24;
/// Delay range between ambient sparks shed off the orbiting ember.
const SPARK_GAP_MS: (f32, f32) = (85.0, 185.0);
/// Duration of the gentle dissolve when the turn ends.
pub const EXIT_MS: f32 = 460.0;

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
        (self.right - self.left).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }
}

/// A point on the composer's rounded-rectangle perimeter, with its clockwise
/// unit tangent `(tx, ty)` and outward unit normal `(nx, ny)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PerimeterPoint {
    pub x: f32,
    pub y: f32,
    pub tx: f32,
    pub ty: f32,
    pub nx: f32,
    pub ny: f32,
}

/// One floating ember spark in composer-box-local coordinates.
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

/// Total perimeter length of a `width × height` rounded rectangle with corner
/// radius `radius`.
pub fn perimeter_length(width: f32, height: f32, radius: f32) -> f32 {
    if width <= 0.0 || height <= 0.0 {
        return 0.0;
    }
    let r = radius.clamp(0.0, width.min(height) * 0.5);
    let top_len = (width - 2.0 * r).max(0.0);
    let side_len = (height - 2.0 * r).max(0.0);
    2.0 * (top_len + side_len) + 2.0 * PI * r
}

/// Samples a point at clockwise arc-length `dist` (wrapping modulo perimeter)
/// along a `width × height` rounded rectangle with corner radius `radius`.
/// `dist = 0` starts at the left end of the top straight edge.
pub fn sample_perimeter(dist: f32, width: f32, height: f32, radius: f32) -> PerimeterPoint {
    let total = perimeter_length(width, height, radius);
    if total <= f32::EPSILON {
        return PerimeterPoint {
            x: width * 0.5,
            y: height * 0.5,
            tx: 1.0,
            ty: 0.0,
            nx: 0.0,
            ny: -1.0,
        };
    }
    let r = radius.clamp(0.0, width.min(height) * 0.5);
    let top_len = (width - 2.0 * r).max(0.0);
    let side_len = (height - 2.0 * r).max(0.0);
    let arc_len = FRAC_PI_2 * r;
    let mut d = dist.rem_euclid(total);

    // 1. Top edge (left → right).
    if d <= top_len {
        return PerimeterPoint {
            x: r + d,
            y: 0.0,
            tx: 1.0,
            ty: 0.0,
            nx: 0.0,
            ny: -1.0,
        };
    }
    d -= top_len;

    // 2. Top-right corner (-PI/2 → 0).
    if d <= arc_len && arc_len > f32::EPSILON {
        let a = -FRAC_PI_2 + (d / arc_len) * FRAC_PI_2;
        let (ca, sa) = (a.cos(), a.sin());
        return PerimeterPoint {
            x: width - r + r * ca,
            y: r + r * sa,
            tx: -sa,
            ty: ca,
            nx: ca,
            ny: sa,
        };
    }
    d -= arc_len;

    // 3. Right edge (top → bottom).
    if d <= side_len {
        return PerimeterPoint {
            x: width,
            y: r + d,
            tx: 0.0,
            ty: 1.0,
            nx: 1.0,
            ny: 0.0,
        };
    }
    d -= side_len;

    // 4. Bottom-right corner (0 → PI/2).
    if d <= arc_len && arc_len > f32::EPSILON {
        let a = (d / arc_len) * FRAC_PI_2;
        let (ca, sa) = (a.cos(), a.sin());
        return PerimeterPoint {
            x: width - r + r * ca,
            y: height - r + r * sa,
            tx: -sa,
            ty: ca,
            nx: ca,
            ny: sa,
        };
    }
    d -= arc_len;

    // 5. Bottom edge (right → left).
    if d <= top_len {
        return PerimeterPoint {
            x: width - r - d,
            y: height,
            tx: -1.0,
            ty: 0.0,
            nx: 0.0,
            ny: 1.0,
        };
    }
    d -= top_len;

    // 6. Bottom-left corner (PI/2 → PI).
    if d <= arc_len && arc_len > f32::EPSILON {
        let a = FRAC_PI_2 + (d / arc_len) * FRAC_PI_2;
        let (ca, sa) = (a.cos(), a.sin());
        return PerimeterPoint {
            x: r + r * ca,
            y: height - r + r * sa,
            tx: -sa,
            ty: ca,
            nx: ca,
            ny: sa,
        };
    }
    d -= arc_len;

    // 7. Left edge (bottom → top).
    if d <= side_len {
        return PerimeterPoint {
            x: 0.0,
            y: height - r - d,
            tx: 0.0,
            ty: -1.0,
            nx: -1.0,
            ny: 0.0,
        };
    }
    d -= side_len;

    // 8. Top-left corner (PI → 3PI/2).
    let frac = if arc_len > f32::EPSILON {
        (d / arc_len).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let a = PI + frac * FRAC_PI_2;
    let (ca, sa) = (a.cos(), a.sin());
    PerimeterPoint {
        x: r + r * ca,
        y: r + r * sa,
        tx: -sa,
        ty: ca,
        nx: ca,
        ny: sa,
    }
}

/// Advances arc-length `dist` clockwise around `perimeter` by `dt_ms`.
pub fn step_orbit(dist: f32, dt_ms: f32, perimeter: f32) -> f32 {
    if perimeter <= f32::EPSILON {
        return 0.0;
    }
    (dist + ORBIT_SPEED_PX * dt_ms / 1000.0).rem_euclid(perimeter)
}

/// Length of the glowing comet tail for a box of `perimeter` px.
pub fn tail_length(perimeter: f32) -> f32 {
    (perimeter * TAIL_MAX_SHARE).min(TAIL_MAX_PX).max(0.0)
}

/// Preserves relative position around the perimeter when the composer resizes.
pub fn scale_dist(dist: f32, from: f32, to: f32) -> f32 {
    if from <= f32::EPSILON || to <= f32::EPSILON {
        0.0
    } else {
        (dist * to / from).rem_euclid(to)
    }
}

/// Next delay in ms before shedding an ambient ember spark.
pub fn next_spark_delay(random: f32) -> f32 {
    let (min, max) = SPARK_GAP_MS;
    min + random.clamp(0.0, 1.0) * (max - min)
}

/// Spawns a floating ember spark at `pt`, drifting outward along its normal
/// and slightly behind its direction of travel.
pub fn spawn_spark(pt: PerimeterPoint, burst: bool, mut random: impl FnMut() -> f32) -> Spark {
    let (out_speed, back_speed, jitter, life_ms, size) = if burst {
        (
            18.0 + random() * 34.0,
            (random() - 0.5) * 44.0,
            (random() - 0.5) * 26.0,
            280.0 + random() * 240.0,
            1.3 + random() * 1.4,
        )
    } else {
        (
            12.0 + random() * 20.0,
            -(8.0 + random() * 18.0),
            (random() - 0.5) * 14.0,
            300.0 + random() * 240.0,
            1.0 + random() * 1.0,
        )
    };
    Spark {
        x: pt.x,
        y: pt.y,
        vx: pt.nx * out_speed + pt.tx * back_speed + pt.ny * jitter,
        vy: pt.ny * out_speed + pt.ty * back_speed - pt.nx * jitter,
        age_ms: 0.0,
        life_ms,
        size,
    }
}

/// Advances all sparks by `dt_ms` with gentle air drag and removes expired ones.
pub fn step_sparks(sparks: &mut Vec<Spark>, dt_ms: f32) {
    let dt = dt_ms / 1000.0;
    let drag = (1.0 - 2.0 * dt).max(0.2);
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
    let head_ms = EXIT_MS * 0.5;
    if elapsed_ms >= head_ms {
        return 0.0;
    }
    let t = elapsed_ms / head_ms;
    (1.0 - t) * (1.0 - t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perimeter_covers_all_four_edges_and_wraps() {
        let (w, h, r) = (600.0, 120.0, 14.0);
        let p = perimeter_length(w, h, r);
        assert!(p > 2.0 * (w + h - 4.0 * r));

        let mut hit_top = false;
        let mut hit_right = false;
        let mut hit_bottom = false;
        let mut hit_left = false;
        for i in 0..200 {
            let pt = sample_perimeter(p * i as f32 / 200.0, w, h, r);
            assert!((-1e-3..=w + 1e-3).contains(&pt.x));
            assert!((-1e-3..=h + 1e-3).contains(&pt.y));
            if pt.y.abs() < 1e-3 {
                hit_top = true;
            }
            if (pt.x - w).abs() < 1e-3 {
                hit_right = true;
            }
            if (pt.y - h).abs() < 1e-3 {
                hit_bottom = true;
            }
            if pt.x.abs() < 1e-3 {
                hit_left = true;
            }
        }
        assert!(hit_top && hit_right && hit_bottom && hit_left);

        let a = sample_perimeter(0.0, w, h, r);
        let b = sample_perimeter(p, w, h, r);
        assert!((a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3);
    }

    #[test]
    fn orbit_steps_smoothly_and_wraps_around_perimeter() {
        let p = 1000.0;
        let d1 = step_orbit(950.0, 500.0, p);
        assert!((d1 - 100.0).abs() < 1e-2);
    }

    #[test]
    fn sparks_drift_outward_and_expire() {
        let pt = sample_perimeter(100.0, 600.0, 120.0, 14.0); // Top edge: ny = -1
        let mut draws = [0.5_f32; 8].into_iter();
        let mut sparks = vec![spawn_spark(pt, false, || draws.next().unwrap_or(0.5))];
        step_sparks(&mut sparks, 100.0);
        assert_eq!(sparks.len(), 1);
        assert!(sparks[0].y < pt.y, "top-edge spark drifts upward");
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
}
