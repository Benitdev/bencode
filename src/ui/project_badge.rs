//! Forge keycap badges for projects and project groups: a dark brushed
//! keycap tinted with the project's hue, a crisp lit top bevel, and a
//! glowing monogram or symbol inside — echoing BenCode's own `B >_` app
//! icon instead of MonoCode's pixel-art mascots.
//!
//! When an agent runs in the project, [`project_badge_view`] draws an
//! orbiting ember spark along the keycap's rounded rim on `MarkLayer`
//! (`ui/marks.rs`), matching the composer's Forge ember comet.

use std::f32::consts::FRAC_PI_2;
use std::time::Duration;

use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{
    AnyElement, App, Bounds, FontWeight, Hsla, IntoElement, ParentElement, Pixels, Point, Styled,
    Window, canvas, div, fill, point, relative,
};

use crate::ui::scale::px;
use crate::ui::spinner;

/// Prefix written into `tab_group_mascots` / `group.mascot` for Forge
/// badge picks so old MonoCode mascot names and `body.eyes.gear` codes
/// upgrade cleanly to the default monogram.
const BADGE_PREFIX: &str = "badge:";

/// One full lap of the orbiting ember around a busy keycap's rim.
const ORBIT_PERIOD: Duration = Duration::from_millis(1600);
/// Fraction of the perimeter covered by the orbiting comet tail.
const TAIL_FRACTION: f32 = 0.28;
/// Orbiting tail dots sampled along the rim.
const TAIL_DOTS: usize = 16;

/// What sits inside a project's Forge keycap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BadgeMark {
    #[default]
    Monogram,
    Terminal,
    Cpu,
    Globe,
    GitBranch,
    Zap,
    Shield,
    Wrench,
}

impl BadgeMark {
    pub const ALL: &[Self] = &[
        Self::Monogram,
        Self::Terminal,
        Self::Cpu,
        Self::Globe,
        Self::GitBranch,
        Self::Zap,
        Self::Shield,
        Self::Wrench,
    ];

    /// How `settings.json` stores this pick (in `tabGroupMascots` / `group.mascot`).
    pub fn code(self) -> &'static str {
        match self {
            Self::Monogram => "badge:monogram",
            Self::Terminal => "badge:terminal",
            Self::Cpu => "badge:cpu",
            Self::Globe => "badge:globe",
            Self::GitBranch => "badge:git-branch",
            Self::Zap => "badge:zap",
            Self::Shield => "badge:shield",
            Self::Wrench => "badge:wrench",
        }
    }

    /// Tooltip label in the project/group menu.
    pub fn label(self) -> &'static str {
        match self {
            Self::Monogram => "Initial",
            Self::Terminal => "Terminal",
            Self::Cpu => "Engine",
            Self::Globe => "Web",
            Self::GitBranch => "Repo",
            Self::Zap => "Tool",
            Self::Shield => "Security",
            Self::Wrench => "Infra",
        }
    }

    /// The `bencode-ui` icon for non-monogram marks.
    pub fn icon(self) -> Option<IconName> {
        match self {
            Self::Monogram => None,
            Self::Terminal => Some(IconName::Terminal),
            Self::Cpu => Some(IconName::Cpu),
            Self::Globe => Some(IconName::Globe),
            Self::GitBranch => Some(IconName::GitBranch),
            Self::Zap => Some(IconName::Zap),
            Self::Shield => Some(IconName::Shield),
            Self::Wrench => Some(IconName::Wrench),
        }
    }

    /// Parses a saved pick. Unknown values, old MonoCode mascot names,
    /// and legacy `body.eyes.gear` codes fall back cleanly to `Monogram`.
    pub fn from_pick(pick: Option<&str>) -> Self {
        let Some(code) = pick.and_then(|value| value.strip_prefix(BADGE_PREFIX)) else {
            return Self::Monogram;
        };
        match code {
            "monogram" => Self::Monogram,
            "terminal" => Self::Terminal,
            "cpu" => Self::Cpu,
            "globe" => Self::Globe,
            "git-branch" => Self::GitBranch,
            "zap" => Self::Zap,
            "shield" => Self::Shield,
            "wrench" => Self::Wrench,
            _ => Self::Monogram,
        }
    }
}

/// A project's or group's Forge keycap identity: its chosen mark and its
/// derived uppercase monogram initial.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProjectBadge {
    pub mark: BadgeMark,
    pub initial: char,
}

impl ProjectBadge {
    pub fn new(mark: BadgeMark, label: &str) -> Self {
        Self {
            mark,
            initial: monogram_for(label),
        }
    }

    pub fn from_pick(pick: Option<&str>, label: &str) -> Self {
        Self::new(BadgeMark::from_pick(pick), label)
    }
}

/// First meaningful character of a project or group name, uppercased.
/// Skips leading punctuation such as `.` in `.config` or `@` in `@scope/pkg`.
fn monogram_for(label: &str) -> char {
    let chosen = label
        .chars()
        .find(|ch| ch.is_alphanumeric())
        .or_else(|| label.chars().find(|ch| !ch.is_whitespace()))
        .unwrap_or('B');
    chosen.to_uppercase().next().unwrap_or(chosen)
}

/// Palette derived from the project's `color` for a Forge keycap.
#[derive(Clone, Copy, Debug)]
struct KeycapPalette {
    surface: Hsla,
    border: Hsla,
    bevel: Hsla,
    glyph: Hsla,
    spark: Hsla,
    spark_core: Hsla,
}

fn keycap_palette(color: Hsla, dark: bool) -> KeycapPalette {
    if dark {
        // Dark obsidian keycap gently tinted with the project's hue, paired
        // with a luminous glyph that pops like the glowing `>_` on BenCode's icon.
        KeycapPalette {
            surface: Hsla {
                h: color.h,
                s: (color.s * 0.42).min(0.42),
                l: 0.13,
                a: 0.96,
            },
            border: Hsla {
                h: color.h,
                s: (color.s * 0.85).min(0.85),
                l: color.l.clamp(0.48, 0.64),
                a: 0.42,
            },
            bevel: Hsla {
                h: color.h,
                s: (color.s * 0.55).min(0.55),
                l: 0.82,
                a: 0.24,
            },
            glyph: Hsla {
                h: color.h,
                s: (color.s * 1.05).min(1.0),
                l: color.l.clamp(0.66, 0.80),
                a: 1.0,
            },
            spark: Hsla {
                h: color.h,
                s: (color.s * 1.1).min(1.0),
                l: 0.74,
                a: 0.95,
            },
            spark_core: Hsla {
                h: color.h,
                s: 0.25,
                l: 0.96,
                a: 1.0,
            },
        }
    } else {
        KeycapPalette {
            surface: Hsla {
                h: color.h,
                s: (color.s * 0.55).min(0.62),
                l: 0.94,
                a: 1.0,
            },
            border: Hsla {
                h: color.h,
                s: (color.s * 0.75).min(0.75),
                l: color.l.clamp(0.42, 0.56),
                a: 0.36,
            },
            bevel: Hsla {
                h: 0.0,
                s: 0.0,
                l: 1.0,
                a: 0.75,
            },
            glyph: Hsla {
                h: color.h,
                s: (color.s * 0.95).min(0.95),
                l: color.l.clamp(0.32, 0.44),
                a: 1.0,
            },
            spark: Hsla {
                h: color.h,
                s: (color.s * 1.0).min(1.0),
                l: 0.48,
                a: 0.95,
            },
            spark_core: Hsla {
                h: color.h,
                s: 0.4,
                l: 0.86,
                a: 1.0,
            },
        }
    }
}

/// A point `(x, y)` in `0..=width, 0..=height` along a rounded rectangle's
/// perimeter, starting at the top-left straight edge and travelling clockwise
/// as `t` wraps around `0..1`.
fn rounded_rect_point(t: f32, width: f32, height: f32, radius: f32) -> (f32, f32) {
    let r = radius.clamp(0.0, width.min(height) * 0.5);
    let top_len = (width - 2.0 * r).max(0.0);
    let side_len = (height - 2.0 * r).max(0.0);
    let arc_len = FRAC_PI_2 * r;
    let total = 2.0 * (top_len + side_len) + 4.0 * arc_len;
    if total <= f32::EPSILON {
        return (width * 0.5, height * 0.5);
    }
    let mut d = t.rem_euclid(1.0) * total;

    // Top edge (left → right).
    if d <= top_len {
        return (r + d, 0.0);
    }
    d -= top_len;

    // Top-right corner (-PI/2 → 0).
    if d <= arc_len {
        let a = -FRAC_PI_2 + (d / arc_len) * FRAC_PI_2;
        return (width - r + r * a.cos(), r + r * a.sin());
    }
    d -= arc_len;

    // Right edge (top → bottom).
    if d <= side_len {
        return (width, r + d);
    }
    d -= side_len;

    // Bottom-right corner (0 → PI/2).
    if d <= arc_len {
        let a = (d / arc_len) * FRAC_PI_2;
        return (width - r + r * a.cos(), height - r + r * a.sin());
    }
    d -= arc_len;

    // Bottom edge (right → left).
    if d <= top_len {
        return (width - r - d, height);
    }
    d -= top_len;

    // Bottom-left corner (PI/2 → PI).
    if d <= arc_len {
        let a = FRAC_PI_2 + (d / arc_len) * FRAC_PI_2;
        return (r + r * a.cos(), height - r + r * a.sin());
    }
    d -= arc_len;

    // Left edge (bottom → top).
    if d <= side_len {
        return (0.0, height - r - d);
    }
    d -= side_len;

    // Top-left corner (PI → 3PI/2).
    let frac = if arc_len > f32::EPSILON {
        (d / arc_len).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let a = std::f32::consts::PI + frac * FRAC_PI_2;
    (r + r * a.cos(), r + r * a.sin())
}

/// Paints the top inner bevel highlight (and steady bar when reduced motion is on).
fn paint_keycap_bevel(
    bounds: Bounds<Pixels>,
    radius_px: f32,
    palette: KeycapPalette,
    steady_busy: bool,
    window: &mut Window,
) {
    let w = crate::ui::scale::logical(bounds.size.width);
    let h = crate::ui::scale::logical(bounds.size.height);
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let hairline = crate::ui::scale::real_px((1.0 / window.scale_factor()).max(0.5));
    let inset = 1.0;

    // Crisp metallic top bevel inside the top edge.
    let bevel_inset = (radius_px * 0.72).clamp(2.0, w * 0.35);
    let bevel_left = bounds.origin.x + px(bevel_inset);
    let bevel_right = bounds.origin.x + bounds.size.width - px(bevel_inset);
    if bevel_right > bevel_left {
        let bevel_top = bounds.origin.y + px(inset);
        window.paint_quad(fill(
            Bounds::from_corners(
                point(bevel_left, bevel_top),
                point(bevel_right, bevel_top + hairline),
            ),
            palette.bevel,
        ));
    }

    if steady_busy {
        // Reduced-motion busy indicator: a calm glowing ember bar along the top rim.
        let bar_inset = (radius_px * 0.6).clamp(2.0, w * 0.3);
        let left = bounds.origin.x + px(bar_inset);
        let right = bounds.origin.x + bounds.size.width - px(bar_inset);
        if right > left {
            let y = bounds.origin.y + px(0.5);
            window.paint_quad(fill(
                Bounds::from_corners(point(left, y), point(right, y + px(1.5))),
                palette.spark,
            ));
        }
    }
}

/// Paints a luminous ember tail and head gliding along the rounded rim using
/// GPU-batched rounded quads (zero CPU path tessellation).
fn paint_orbit_overlay(
    bounds: Bounds<Pixels>,
    radius_px: f32,
    palette: KeycapPalette,
    phase: f32,
    window: &mut Window,
) {
    let w = crate::ui::scale::logical(bounds.size.width);
    let h = crate::ui::scale::logical(bounds.size.height);
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let inset_box = 0.5;
    let rw = (w - inset_box * 2.0).max(1.0);
    let rh = (h - inset_box * 2.0).max(1.0);
    let rr = (radius_px - inset_box).max(1.0);
    let at = |t: f32| -> Point<Pixels> {
        let (x, y) = rounded_rect_point(t, rw, rh, rr);
        point(
            bounds.origin.x + px(inset_box + x),
            bounds.origin.y + px(inset_box + y),
        )
    };

    let base_r = (w * 0.045).clamp(0.6, 1.0);
    for step in 0..TAIL_DOTS {
        let frac = (step + 1) as f32 / TAIL_DOTS as f32;
        let t = phase - (1.0 - frac) * TAIL_FRACTION;
        let pt = at(t);
        let r = px(base_r * (0.55 + 0.55 * frac));
        let alpha = frac * frac * palette.spark.a;
        window.paint_quad(
            fill(
                Bounds::from_corners(point(pt.x - r, pt.y - r), point(pt.x + r, pt.y + r)),
                palette.spark.opacity(alpha),
            )
            .corner_radii(r),
        );
    }

    // Bright leading spark pin at the comet head.
    let head = at(phase);
    let dot_r = px((w * 0.075).clamp(1.0, 1.8));
    window.paint_quad(
        fill(
            Bounds::from_corners(
                point(head.x - dot_r, head.y - dot_r),
                point(head.x + dot_r, head.y + dot_r),
            ),
            palette.spark_core,
        )
        .corner_radii(dot_r),
    );
}

fn render_badge_base(
    badge: ProjectBadge,
    size: f32,
    color: Hsla,
    busy_border: bool,
    steady_busy: bool,
    cx: &App,
) -> (gpui::Div, f32, KeycapPalette) {
    let dark = cx.theme().is_dark();
    let palette = keycap_palette(color, dark);
    let radius = (size * 0.28).clamp(3.0, 8.0);

    let border_color = if busy_border || steady_busy {
        palette.border.opacity((palette.border.a + 0.18).min(0.85))
    } else {
        palette.border
    };

    let glyph: AnyElement = match badge.mark.icon() {
        Some(icon_name) => {
            let glyph_px = (size * 0.60).clamp(8.5, 20.0);
            Icon::new(icon_name)
                .size(IconSize::Xs)
                .color(palette.glyph)
                .scale(glyph_px / 12.0)
                .into_any_element()
        }
        None => {
            let font_px = (size * 0.60).clamp(8.5, 18.0);
            div()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(font_px))
                .line_height(relative(1.0))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.glyph)
                .child(badge.initial.to_string())
                .into_any_element()
        }
    };

    let bevel = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            paint_keycap_bevel(bounds, radius, palette, steady_busy, window);
        },
    )
    .absolute()
    .inset_0();

    let el = div()
        .relative()
        .flex()
        .flex_none()
        .size(px(size))
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .bg(palette.surface)
        .border_1()
        .border_color(border_color)
        .child(glyph)
        .child(bevel);
    (el, radius, palette)
}

/// Static Forge keycap badge at `size` px.
pub fn project_badge_still(badge: ProjectBadge, size: f32, color: Hsla, cx: &App) -> AnyElement {
    render_badge_base(badge, size, color, false, false, cx)
        .0
        .into_any_element()
}

/// Forge keycap badge that animates an orbiting ember on `MarkLayer` while
/// `busy` is true. Only the rim orbit overlay joins `MarkLayer`; the static
/// keycap and glyph stay cached inside their region.
pub fn project_badge_view(
    badge: ProjectBadge,
    size: f32,
    color: Hsla,
    busy: bool,
    cx: &App,
) -> AnyElement {
    if !busy {
        return project_badge_still(badge, size, color, cx);
    }
    if spinner::still(cx) {
        return render_badge_base(badge, size, color, true, true, cx)
            .0
            .into_any_element();
    }
    let (base, radius, palette) = render_badge_base(badge, size, color, true, false, cx);
    let orbit = crate::ui::marks::mark(
        move |_| {
            let phase = spinner::cycle(ORBIT_PERIOD);
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    paint_orbit_overlay(bounds, radius, palette, phase, window);
                },
            )
            .size_full()
            .into_any_element()
        },
        cx,
    );
    base.child(div().absolute().inset_0().child(orbit))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monogram_picks_first_alphanumeric_and_uppercases() {
        assert_eq!(monogram_for("bencode"), 'B');
        assert_eq!(monogram_for("DemoApp"), 'D');
        assert_eq!(monogram_for(".config"), 'C');
        assert_eq!(monogram_for("@acme/web"), 'A');
        assert_eq!(monogram_for("  42-lab"), '4');
        assert_eq!(monogram_for(""), 'B');
        assert_eq!(monogram_for("   "), 'B');
    }

    #[test]
    fn badge_mark_round_trips_and_upgrades_legacy_mascots() {
        for &mark in BadgeMark::ALL {
            assert_eq!(BadgeMark::from_pick(Some(mark.code())), mark);
        }
        // Legacy MonoCode mascot names and BenCode figure codes default to Monogram.
        assert_eq!(BadgeMark::from_pick(Some("robot")), BadgeMark::Monogram);
        assert_eq!(
            BadgeMark::from_pick(Some("flame.big.antenna")),
            BadgeMark::Monogram
        );
        assert_eq!(
            BadgeMark::from_pick(Some("badge:unknown")),
            BadgeMark::Monogram
        );
        assert_eq!(BadgeMark::from_pick(None), BadgeMark::Monogram);
    }

    #[test]
    fn rounded_rect_perimeter_stays_within_bounds_and_wraps() {
        let (w, h, r) = (16.0, 16.0, 4.0);
        for i in 0..=40 {
            let t = i as f32 / 40.0;
            let (x, y) = rounded_rect_point(t, w, h, r);
            assert!(
                (-1e-3..=w + 1e-3).contains(&x) && (-1e-3..=h + 1e-3).contains(&y),
                "out of bounds at t={t}: ({x}, {y})"
            );
        }
        let start = rounded_rect_point(0.0, w, h, r);
        let wrap = rounded_rect_point(1.0, w, h, r);
        assert!((start.0 - wrap.0).abs() < 1e-3 && (start.1 - wrap.1).abs() < 1e-3);
    }
}
