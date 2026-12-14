//! A small pixel panorama for each harness. Draw into a palette-indexed
//! buffer first so adjacent pixels can share one GPUI quad.
use crate::harness::HarnessKind;
use crate::ui::{marks, scale::px, spinner};
use bencode_ui::theme::ActiveTheme;
use gpui::{
    AnyElement, App, Bounds, Hsla, IntoElement, ParentElement, Styled, canvas, div, fill, point,
    size,
};
use std::time::Duration;

const W: i32 = 112;
const H: i32 = 40;
const PERIOD: i32 = 160;
const FRAME: Duration = Duration::from_millis(120);

pub(super) fn min_height() -> gpui::Pixels {
    px((H + 6) as f32)
}

pub(super) fn next_frame(active: bool) -> Option<Duration> {
    (active && marks::has_sky()).then(|| spinner::until_step(FRAME))
}

struct Sky([u8; (W * H) as usize]);

impl Sky {
    fn put(&mut self, x: i32, y: i32, ink: u8) {
        if (0..W).contains(&x) && (0..H).contains(&y) {
            self.0[(y * W + x) as usize] = ink;
        }
    }

    fn stars(&mut self, t: i32, drift: i32) {
        for (i, (x, y)) in [
            (14, 18),
            (24, 11),
            (34, 7),
            (21, 29),
            (77, 31),
            (86, 8),
            (96, 15),
            (91, 25),
            (72, 5),
        ]
        .into_iter()
        .enumerate()
        {
            let phase = (t + i as i32 * 23) % 80;
            let x = x - drift;
            self.put(x, y, if phase < 14 { 3 } else { 1 });
            if phase < 9 && i % 2 == 0 {
                for (a, b) in [(-1, 0), (1, 0), (0, 1), (0, -1)] {
                    self.put(x + a, y + b, 1);
                }
            }
        }
    }

    fn orbit(&mut self, t: i32, hole: bool) {
        let slope = if hole { 10 } else { 4 };
        for x in -30i32..=30 {
            for y in -14i32..=14 {
                let d = x * x + y * y;
                let v = y + x / slope;
                let ink = if hole {
                    let arc = x * x + (v + 1).pow(2);
                    if d < 81 {
                        continue;
                    } else if d < 102 || v == 0 {
                        4
                    } else if (125..=155).contains(&arc) && v < 0 {
                        2
                    } else if v.abs() <= 2 && x.abs() < 26 {
                        if (x + t / 2).rem_euclid(16) < 5 { 3 } else { 1 }
                    } else {
                        continue;
                    }
                } else {
                    let ring = x * x + v * v * 20;
                    if (480..=730).contains(&ring) && (v >= 0 || d > 144) {
                        if ring < 585 { 4 } else { 2 }
                    } else if d <= 144 {
                        let light = (x + 5).pow(2) + (y + 4).pow(2);
                        if light > 180 {
                            1
                        } else if light > 105 || (y - x / 4).rem_euclid(6) == 0 {
                            2
                        } else {
                            3
                        }
                    } else {
                        continue;
                    }
                };
                self.put(56 + x, 19 + y, ink);
            }
        }
        if !hole {
            let angle = t as f32 * std::f32::consts::TAU / PERIOD as f32;
            let x = (angle.cos() * 31.).round() as i32;
            let y = (angle.sin() * 8.).round() as i32 - x / 4;
            if angle.sin() > 0. || x.abs() > 13 {
                for i in -1..=1 {
                    self.put(56 + x + i, 19 + y, 4);
                    self.put(56 + x, 19 + y + i, 4);
                }
            }
        }
    }

    fn sunset(&mut self, t: i32) {
        // The gaps in the setting sun widen toward the waterline.
        for x in -43i32..=43 {
            for y in -12i32..=8 {
                if x * x + y * y <= 144 && !matches!(y, 2 | 5 | 7) {
                    self.put(56 + x, 17 + y, if y < 0 { 3 } else { 2 });
                }
            }
            let shore = 26 - (x.abs() - 20).max(0) / 4;
            for y in shore..=26 {
                if y == shore || (x + y) % 2 == 0 {
                    self.put(56 + x, y, 1);
                }
            }
        }
        for i in 0i32..6 {
            let wave = ((t as f32 / 80. * std::f32::consts::TAU + i as f32).sin() * 3.) as i32;
            for x in -10 + i..=10 - i {
                if (x + 2 * i).rem_euclid(9) > 1 {
                    self.put(56 + wave + x, 27 + i * 2, if i < 3 { 2 } else { 1 });
                }
            }
        }
        for (i, y) in [(0, 12), (9, 8)] {
            let x = 14 + (t / 2 + i) % 80;
            for u in -3i32..=3 {
                self.put(x + u, y - (u.abs() % 3) * ((t / 6 + i) % 2), 2);
            }
        }
    }

    fn island(&mut self, t: i32) {
        let top = 21 + (2. * (t as f32 * std::f32::consts::TAU / 80.).sin()).round() as i32;
        for x in -19i32..=19 {
            for y in 0..=(19 - x.abs()) / 2 {
                self.put(
                    56 + x,
                    top + y,
                    if y == 0 {
                        4
                    } else if x < 0 {
                        2
                    } else {
                        1
                    },
                );
            }
        }
        for (x, h) in [(49, 8), (57, 15), (63, 10)] {
            for y in 1..=h {
                let width = (h - y) / 4;
                for u in -width..=width {
                    if y > 2 || u == 0 {
                        self.put(x + u, top - y, if u < 0 { 3 } else { 2 });
                    }
                }
            }
        }
        for x in [44, 45, 68] {
            for y in 1..16 {
                if (y + x - t / 2).rem_euclid(8) < 5 {
                    self.put(x, top + y, if y < 8 { 3 } else { 1 });
                }
            }
        }
    }

    fn city(&mut self, t: i32) {
        for (i, height) in [7, 11, 9, 16, 12, 21, 13, 10, 15, 8, 6]
            .into_iter()
            .enumerate()
        {
            let x = 18 + 7 * i as i32;
            for y in 27 - height..27 {
                for u in 0..6 {
                    let lit = y % 3 == 0 && u % 2 == 1 && (x + u * 7 + y + t / 16) % 5 < 2;
                    self.put(
                        x + u,
                        y,
                        if lit {
                            3
                        } else if u == 0 || y == 27 - height {
                            2
                        } else {
                            1
                        },
                    );
                }
            }
            for y in 0..height / 4 {
                self.put(x + 1, 30 + 2 * y, 1);
                self.put(x + 2, 30 + 2 * y, 1);
            }
        }
        for x in 12..100 {
            self.put(x, 28, 2);
            if (x - t / 2).rem_euclid(80) < 6 {
                self.put(x, 27, 4);
            }
        }
    }

    fn frame(kind: HarnessKind, t: i32, drift: i32) -> Self {
        let mut sky = Self([0; (W * H) as usize]);
        match kind {
            HarnessKind::Claude => sky.sunset(t),
            HarnessKind::Codex => sky.orbit(t, false),
            HarnessKind::Grok => sky.orbit(t, true),
            HarnessKind::Antigravity => sky.island(t),
            HarnessKind::OpenCode => sky.city(t),
        }
        if kind != HarnessKind::Claude {
            sky.stars(t, drift);
        }
        sky
    }
}

// One ink per harness. Opacity, rather than different hues, gives depth.
fn palette(kind: HarnessKind, dark: bool) -> [Hsla; 4] {
    let rgb = match kind {
        HarnessKind::Codex => 0x9daed9,
        HarnessKind::Claude => 0xe1a180,
        HarnessKind::Grok => 0xbec0ca,
        HarnessKind::Antigravity => 0x8fbed1,
        HarnessKind::OpenCode => 0x88bcae,
    };
    let mut ink = Hsla::from(gpui::rgb(rgb));
    if !dark {
        ink.l = 0.34;
    }
    [0.14, 0.27, 0.43, 0.59].map(|a| Hsla { a, ..ink })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Placement {
    Greeting,
    Corner,
}

pub(super) fn scene(
    model: &str,
    harness: &str,
    placement: Placement,
    cx: &App,
) -> Option<AnyElement> {
    let kind =
        crate::harness::catalog::harness_of(model).or_else(|| HarnessKind::from_id(harness))?;
    let corner = placement == Placement::Corner;
    let still = spinner::still(cx);
    let mut colors = palette(kind, cx.theme().is_dark());
    if corner {
        for color in &mut colors {
            color.a *= 0.46;
        }
    }
    let build = move |_: &App| {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let cell = px(if corner { 2.5 } else { 3. })
                    .min(bounds.size.width / W as f32)
                    .min(bounds.size.height / (H + 6) as f32);
                if cell < px(1.) {
                    return;
                }
                let t = if still {
                    0
                } else {
                    (spinner::cycle(FRAME * PERIOD as u32) * PERIOD as f32) as i32
                };
                let cursor = window.mouse_position();
                let drift = if !still && bounds.contains(&cursor) {
                    (((cursor.x - bounds.center().x) / bounds.size.width) * 4.).round() as i32
                } else {
                    0
                };
                let sky = Sky::frame(kind, t, drift);
                let (left, top) = if corner {
                    let width = cell * W as f32;
                    // Keep the motif above the input when the side margin is narrow.
                    let gutter =
                        (bounds.size.width - px(crate::ui::composer::COMPOSER_MAX_WIDTH)) / 2.;
                    let lift = (width - gutter)
                        .max(px(0.))
                        .min(px(116.))
                        .min(bounds.size.height / 3.)
                        .min(bounds.size.height - cell * (H + 2) as f32);
                    (
                        bounds.right() - width,
                        bounds.bottom() - cell * (H + 2) as f32 - lift,
                    )
                } else {
                    (
                        bounds.center().x - cell * (W / 2) as f32,
                        bounds.bottom() - cell * (H + 2) as f32,
                    )
                };
                for (y, row) in sky.0.as_chunks::<{ W as usize }>().0.iter().enumerate() {
                    let mut x = 0;
                    while x < row.len() {
                        let start = x;
                        let ink = row[x];
                        x += 1;
                        while x < row.len() && row[x] == ink {
                            x += 1;
                        }
                        if ink != 0 {
                            let origin = point(left + cell * start as f32, top + cell * y as f32);
                            window.paint_quad(fill(
                                Bounds::new(origin, size(cell * (x - start) as f32, cell)),
                                colors[ink as usize - 1],
                            ));
                        }
                    }
                }
            },
        )
        .size_full()
        .into_any_element()
    };
    let animation = if still {
        build(cx)
    } else {
        marks::mark_at(marks::Pace::Sky, build, cx)
    };
    Some(
        div()
            .absolute()
            .inset_0()
            .child(animation)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_harness_has_a_distinct_moving_sky() {
        let mut frames = Vec::new();
        for kind in crate::harness::ALL_HARNESSES {
            let first = Sky::frame(kind, 0, 0).0;
            assert!(!frames.contains(&first));
            assert_ne!(first, Sky::frame(kind, 17, 0).0);
            for t in 0..PERIOD {
                assert!(Sky::frame(kind, t, t % 5 - 2).0.iter().all(|&ink| ink <= 4));
            }
            frames.push(first);
        }
    }
}
