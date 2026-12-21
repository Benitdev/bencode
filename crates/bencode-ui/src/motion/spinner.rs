use std::{
    f32::consts::{FRAC_PI_2, TAU},
    time::Duration,
};

use gpui::{
    Animation, AnimationExt, App, BorderStyle, Bounds, Edges, ElementId, Hsla, IntoElement, Pixels,
    RenderOnce, Styled, Window, canvas, div, fill, point, prelude::*, quad,
};

use crate::primitives::{Icon, IconName};
use crate::theme::{ActiveTheme, IconSize};

/// Where in its cycle a still spinner rests.
const STILL: f32 = 0.3;
/// Overlapping rounded quads forming the sweeping arc.
const ARC_DOTS: usize = 18;

/// A ring or rotating icon that holds a still frame under reduced motion.
#[derive(IntoElement)]
pub struct Spinner {
    id: ElementId,
    size: IconSize,
    color: Option<Hsla>,
    icon: Option<IconName>,
}

impl Spinner {
    pub const RING_PERIOD: Duration = Duration::from_millis(900);
    pub const ICON_PERIOD: Duration = Duration::from_secs(1);

    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            size: IconSize::Md,
            color: None,
            icon: None,
        }
    }

    pub fn size(mut self, size: IconSize) -> Self {
        self.size = size;
        self
    }

    /// Defaults to muted text.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    /// Rotates an icon in the same slot instead of painting the ring.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// A ring frame for hosts that step animation with their own clock.
    pub fn ring_at(
        size: IconSize,
        color: Hsla,
        progress: Option<f32>,
        cx: &App,
    ) -> gpui::AnyElement {
        let t = progress.unwrap_or(STILL);
        div()
            .flex_none()
            .size(cx.theme().icon_size(size))
            .child(ring_face(color, t))
            .into_any_element()
    }

    /// An icon frame for hosts that step animation with their own clock.
    pub fn icon_at(
        icon: IconName,
        size: IconSize,
        color: Hsla,
        progress: Option<f32>,
    ) -> gpui::AnyElement {
        Icon::new(icon)
            .size(size)
            .color(color)
            .when_some(progress, |icon, t| icon.rotate(gpui::percentage(t)))
            .into_any_element()
    }
}

fn ring_face(color: Hsla, t: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            let side = bounds.size.width.min(bounds.size.height);
            let center = bounds.center();
            let stroke = side / 8.0;
            let radius = side / 2.0 - stroke;
            let outer = radius + stroke * 0.5;
            window.paint_quad(quad(
                Bounds::from_corners(
                    point(center.x - outer, center.y - outer),
                    point(center.x + outer, center.y + outer),
                ),
                outer,
                Hsla::transparent_black(),
                Edges::all(stroke),
                color.opacity(0.2),
                BorderStyle::Solid,
            ));
            let bump = 0.5 - 0.5 * (TAU * t).cos();
            let sweep = TAU * (0.2 + 0.3 * bump);
            let from = -FRAC_PI_2 + TAU * t;
            let dot_r = stroke * 0.5;
            for step in 0..=ARC_DOTS {
                let angle = from + sweep * step as f32 / ARC_DOTS as f32;
                let at = point(
                    center.x + radius * angle.cos(),
                    center.y + radius * angle.sin(),
                );
                window.paint_quad(
                    fill(
                        Bounds::from_corners(
                            point(at.x - dot_r, at.y - dot_r),
                            point(at.x + dot_r, at.y + dot_r),
                        ),
                        color,
                    )
                    .corner_radii(dot_r),
                );
            }
        },
    )
    .size_full()
}

impl RenderOnce for Spinner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let color = self.color.unwrap_or(theme.colors.fg_muted);
        let still = cx.reduce_motion() || theme.reduced_motion;
        if let Some(icon) = self.icon
            && !still
        {
            use gpui::component::{Sizable, spinner::Spinner as KitSpinner};
            return div()
                .id(self.id)
                .flex_none()
                .size(theme.icon_size(self.size))
                .child(
                    KitSpinner::new()
                        .icon(gpui::component::Icon::empty().path(icon.path()))
                        .with_size(theme.icon_size(self.size).to_pixels(window.rem_size()))
                        .color(color)
                        .ease(|t| t),
                )
                .into_any_element();
        }
        let draw = move |progress| match self.icon {
            Some(icon) => Self::icon_at(icon, self.size, color, progress),
            None => ring_face(color, progress.unwrap_or(STILL)).into_any_element(),
        };
        let frame = div().flex_none().size(theme.icon_size(self.size));
        if still {
            return frame.child(draw(None)).into_any_element();
        }
        frame
            .with_animation(
                self.id,
                Animation::new(Self::RING_PERIOD).repeat(),
                move |frame, t| frame.child(draw(Some(t))),
            )
            .into_any_element()
    }
}
