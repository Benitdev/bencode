//! A rail: a spine down a group of rows, each entry branching off it on a
//! quarter circle tangent to the spine above and to the row's line beside
//! it, so nothing turns a hard corner. Every row paints its own piece, so the
//! rail follows however tall a row turns out to be, virtualized or not.
//!
//! Each piece (spine, curve, and short horizontal run-out) is built as a
//! single closed path and painted with `paint_path`, so the straight rail and
//! its branch share one stroke, one shader, and one anti-aliasing pass with no
//! seam, mask edge, or double-painted translucent pixels.

use std::f32::consts::{FRAC_PI_2, PI};

use gpui::{
    AnyElement, Bounds, Canvas, Div, Hsla, ParentElement, Path, PathBuilder, Pixels, Point, Styled,
    Window, canvas, div, point,
};

use super::turns::Rail;
use crate::ui::scale::{px, real_px};

/// The spine's left edge: the middle of the 14px icon slot above it.
const SPINE_X: f32 = 7.0;
/// Where a row on the rail starts its content.
const INDENT: f32 = 20.0;
/// Outer radius of the branch curve.
const RADIUS: f32 = 7.0;
/// Short horizontal run-out past the quarter circle so the branch lands level
/// at the same crisp weight as the vertical spine, leaving a 4px gap before
/// `INDENT`.
const TAIL: f32 = 2.0;

/// `body` on `rail`, indented past it. `branch_y` is how far below the
/// row's top the branch meets it: the middle of its first line.
pub(super) fn on_rail(body: AnyElement, rail: Rail, branch_y: Pixels, color: Hsla) -> Div {
    let pieces = (rail != Rail::Off).then(|| {
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| paint(bounds, rail, branch_y, color, window),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    });
    div()
        .relative()
        .min_w_0()
        .pl(px(INDENT))
        .children(pieces)
        .child(body)
}

/// The spine's opening stretch, from `from` below its top to its bottom: the
/// line out of an open header's icon/chevron down to the rail under it. Its
/// left edge goes where the rows on that rail start, so the two meet on the
/// same pixel column.
pub(super) fn drop_line(from: Pixels, color: Hsla) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let device = Device(window.scale_factor());
            let x = spine_x(bounds, device);
            let top = device.snap(bounds.top() + from);
            let bottom = device.snap(bounds.bottom());
            if bottom <= top {
                return;
            }
            if let Some(path) = rect_path(x, top, x + device.hairline(), bottom) {
                window.paint_path(path, color);
            }
        },
    )
}

/// Paints `rail` down the left of `bounds` as a single continuous path.
fn paint(bounds: Bounds<Pixels>, rail: Rail, branch_y: Pixels, color: Hsla, window: &mut Window) {
    let device = Device(window.scale_factor());
    let width = device.hairline();
    let x = spine_x(bounds, device);
    let top = device.snap(bounds.top());
    let bottom = device.snap(bounds.bottom());
    let path = match rail {
        Rail::Off => None,
        Rail::Through => (bottom > top)
            .then(|| rect_path(x, top, x + width, bottom))
            .flatten(),
        Rail::Branch | Rail::Last => {
            if bottom <= top {
                return;
            }
            // The branch's horizontal run-out sits on whole device pixels,
            // centered on `branch_y`, and never extends past the row's bounds.
            let branch_bottom = device
                .snap(bounds.top() + branch_y + width * 0.5)
                .min(bottom);
            if branch_bottom <= top {
                return;
            }
            let max_r = (branch_bottom - top).max(width);
            let radius = device.snap(px(RADIUS)).min(max_r);
            let tail = device.snap(px(TAIL));
            branch_path(
                x,
                top,
                bottom,
                branch_bottom,
                width,
                radius,
                tail,
                rail == Rail::Branch,
            )
        }
    };
    if let Some(path) = path {
        window.paint_path(path, color);
    }
}

/// Builds a pixel-snapped vertical strip `[left, right] x [top, bottom]`.
fn rect_path(left: Pixels, top: Pixels, right: Pixels, bottom: Pixels) -> Option<Path> {
    let mut path = PathBuilder::fill();
    path.move_to(point(left, top));
    path.line_to(point(right, top));
    path.line_to(point(right, bottom));
    path.line_to(point(left, bottom));
    path.close();
    path.build().ok()
}

/// Builds one closed, non-self-intersecting contour for `Rail::Last`
/// (`continues = false`) or `Rail::Branch` (`continues = true`): the vertical
/// spine `[x, x + w]` smoothly turning through a concentric quarter circle of
/// outer radius `radius` into a horizontal run-out of length `tail` ending on
/// `[branch_bottom - w, branch_bottom]`.
#[allow(clippy::too_many_arguments)]
fn branch_path(
    x: Pixels,
    top: Pixels,
    bottom: Pixels,
    branch_bottom: Pixels,
    width: Pixels,
    radius: Pixels,
    tail: Pixels,
    continues: bool,
) -> Option<Path> {
    let x_l = f32::from(x);
    let w = f32::from(width);
    let x_r = x_l + w;
    let y_top = f32::from(top);
    let y_bot = f32::from(bottom);
    let y_b = f32::from(branch_bottom);
    let y_b_in = y_b - w;
    let r_out = f32::from(radius);
    let r_in = (r_out - w).max(0.0);
    let tail_len = f32::from(tail).max(0.0);

    // Center of both concentric quarter-circle arcs:
    // - angle `PI` is `(cx - r, cy)` on the vertical spine
    // - angle `FRAC_PI_2` is `(cx, cy + r)` on the horizontal branch (y points down)
    let cx = x_l + r_out;
    let cy = y_b - r_out;
    let end_x = cx + tail_len;

    let mut path = PathBuilder::fill();
    // Top cap and upper-right edge of the spine down to where the inner arc
    // leaves tangent to `x_r`.
    path.move_to(point(real_px(x_l), real_px(y_top)));
    path.line_to(point(real_px(x_r), real_px(y_top)));
    if cy > y_top {
        path.line_to(point(real_px(x_r), real_px(cy)));
    }
    // Inner quarter circle: `(x_r, cy)` -> `(cx, y_b_in)`.
    if r_in > 0.0 {
        arc_quads(&mut path, cx, cy, r_in, PI, FRAC_PI_2, 2);
    } else {
        path.line_to(point(real_px(cx), real_px(y_b_in)));
    }
    // Horizontal run-out and right end cap.
    if tail_len > 0.0 {
        path.line_to(point(real_px(end_x), real_px(y_b_in)));
    }
    path.line_to(point(real_px(end_x), real_px(y_b)));
    if tail_len > 0.0 {
        path.line_to(point(real_px(cx), real_px(y_b)));
    }

    if continues && r_out > w {
        // Outer arc back from `FRAC_PI_2` only until it meets `x_r` (the
        // right edge of the continuing spine), then straight down to `y_bot`.
        let join_angle = ((x_r - cx) / r_out).clamp(-1.0, 1.0).acos();
        arc_quads(&mut path, cx, cy, r_out, FRAC_PI_2, join_angle, 2);
        if y_bot > cy + r_out * join_angle.sin() {
            path.line_to(point(real_px(x_r), real_px(y_bot)));
        }
        path.line_to(point(real_px(x_l), real_px(y_bot)));
    } else if continues {
        path.line_to(point(real_px(x_r), real_px(y_bot)));
        path.line_to(point(real_px(x_l), real_px(y_bot)));
    } else {
        // Outer quarter circle all the way back to `(x_l, cy)`, then up the
        // left edge of the spine.
        arc_quads(&mut path, cx, cy, r_out, FRAC_PI_2, PI, 2);
    }

    path.close();
    path.build().ok()
}

/// Appends a circular arc from `start` to `end` (radians, y pointing down) as
/// `segments` exact-tangent quadratic Bézier curves. With 2 segments per
/// quarter circle (45° each), radial error stays under 0.02px and the curve
/// passes straight to GPUI's Slug quadratic shader without cubic flattening.
fn arc_quads(
    path: &mut PathBuilder,
    cx: f32,
    cy: f32,
    r: f32,
    start: f32,
    end: f32,
    segments: usize,
) {
    let step = (end - start) / segments as f32;
    let half = step * 0.5;
    let ctrl_r = r / half.cos();
    for i in 0..segments {
        let a0 = start + step * i as f32;
        let a1 = start + step * (i + 1) as f32;
        let am = a0 + half;
        let ctrl = Point::new(
            real_px(cx + ctrl_r * am.cos()),
            real_px(cy + ctrl_r * am.sin()),
        );
        let to = Point::new(real_px(cx + r * a1.cos()), real_px(cy + r * a1.sin()));
        path.curve_to(to, ctrl);
    }
}

/// The spine's left edge in a row on the rail that starts at `bounds`.
fn spine_x(bounds: Bounds<Pixels>, device: Device) -> Pixels {
    device.snap(bounds.left() + px(SPINE_X))
}

/// The window's device pixels, `.0` to a logical pixel.
#[derive(Clone, Copy)]
struct Device(f32);

impl Device {
    /// `length` on a whole device pixel, rounded half toward zero as GPUI
    /// snaps what it paints, so a piece painted here lands on the pixel
    /// GPUI gives a laid-out element at the same place.
    fn snap(self, length: Pixels) -> Pixels {
        let device = f32::from(length) * self.0;
        real_px((device.abs() - 0.5).ceil().copysign(device) / self.0)
    }

    /// A hairline: one logical pixel, never under one device pixel.
    fn hairline(self) -> Pixels {
        real_px(self.0.round().max(1.0) / self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_and_last_paths_build_across_scales_and_compact_rows() {
        for scale in [1.0, 1.5, 2.0, 3.0] {
            let device = Device(scale);
            let width = device.hairline();
            let x = device.snap(real_px(23.3));
            let top = device.snap(real_px(100.4));
            let bottom = device.snap(real_px(130.7));
            let branch_bottom = device.snap(real_px(115.5));
            let radius = device.snap(real_px(RADIUS));
            let tail = device.snap(real_px(TAIL));

            assert!(rect_path(x, top, x + width, bottom).is_some());
            assert!(
                branch_path(x, top, bottom, branch_bottom, width, radius, tail, true).is_some()
            );
            assert!(
                branch_path(x, top, bottom, branch_bottom, width, radius, tail, false).is_some()
            );

            // Compact row where `branch_bottom - top` is smaller than `RADIUS`.
            let tight_bottom = device.snap(top + width * 3.0);
            let tight_r = (tight_bottom - top).max(width);
            assert!(
                branch_path(
                    x,
                    top,
                    tight_bottom,
                    tight_bottom,
                    width,
                    tight_r,
                    tail,
                    true
                )
                .is_some()
            );
            assert!(
                branch_path(
                    x,
                    top,
                    tight_bottom,
                    tight_bottom,
                    width,
                    tight_r,
                    tail,
                    false
                )
                .is_some()
            );
        }
    }

    #[test]
    fn snap_lands_on_whole_device_pixels_half_toward_zero() {
        let retina = Device(2.0);
        assert_eq!(f32::from(retina.snap(real_px(10.25))), 10.0);
        assert_eq!(f32::from(retina.snap(real_px(10.75))), 10.5);
        assert_eq!(f32::from(retina.snap(real_px(10.8))), 11.0);
        assert_eq!(f32::from(retina.hairline()), 1.0);
        assert_eq!(f32::from(Device(1.0).hairline()), 1.0);
    }
}
