//! BenCode's look on Kit's resize handle.
//!
//! Kit owns the band, its cursor and pointer tracking. Its own appearance
//! rests as a hairline with a 3px pill, which would draw a line through every
//! channel between floating cards. These looks keep the dividers BenCode drew
//! before the migration.

use std::rc::Rc;

use gpui::base::ResizeHandleContext;
use gpui::component::resizable::ResizeHandle;
use gpui::{
    AnyElement, Axis, ElementId, Hsla, IntoElement, ParentElement, Pixels, Render, Styled, div,
    prelude::*,
};

use crate::theme::{ActiveTheme, px_to_rems};

/// What a divider paints.
#[derive(Clone, Copy)]
pub enum SashLook {
    /// Clear at rest. A 2×40 pill on hover, in the accent while held.
    Grip,
    /// A hairline in the border color that lights up in the focus color on
    /// hover. `snapped`: two pixels wide in the focus color.
    Line { snapped: bool },
    /// The whole channel, `extent` thick, tinted `hover` on hover and `held`
    /// while dragged.
    Channel {
        extent: Pixels,
        hover: Hsla,
        held: Hsla,
    },
}

/// A Kit resize handle straddling its parent's leading edge, wearing `look`.
/// `held`: the app is tracking a drag on it, which Kit may not see when the
/// app follows the pointer itself.
pub fn sash<T: 'static, E: 'static + Render>(
    id: impl Into<ElementId>,
    axis: Axis,
    look: SashLook,
    held: bool,
) -> ResizeHandle<T, E> {
    gpui::component::resizable::resize_handle(id, axis)
        .with_appearance(appearance(axis, look, held))
}

pub(super) fn paint_handle(
    axis: Axis,
    look: SashLook,
    held: bool,
    handle: &ResizeHandleContext,
    window: &gpui::Window,
    cx: &gpui::App,
) -> AnyElement {
    let held = held || handle.is_active();
    let hovered = held || matches!(handle.state(), gpui::base::ResizeHandleState::Hovered);
    paint(axis, look, hovered, held, window.rem_size(), cx)
}

pub(super) fn appearance(
    axis: Axis,
    look: SashLook,
    held: bool,
) -> gpui::base::ResizeHandleRenderer {
    Rc::new(move |handle: &ResizeHandleContext, window, cx| {
        Some(paint_handle(axis, look, held, handle, window, cx))
    })
}

/// Kit gives the appearance a one-pixel content box on the boundary.
/// Anything thicker overhangs it by hand: flex centering returns an
/// overflowing item to the start.
fn across(axis: Axis, el: gpui::Div, thickness: Pixels) -> gpui::Div {
    let pull = (thickness - gpui::px(1.0)) * -0.5;
    match axis {
        Axis::Horizontal => el.w(thickness).h_full().ml(pull),
        Axis::Vertical => el.h(thickness).w_full().mt(pull),
    }
}

fn paint(
    axis: Axis,
    look: SashLook,
    hovered: bool,
    held: bool,
    rem: Pixels,
    cx: &gpui::App,
) -> AnyElement {
    let colors = &cx.theme().colors;
    let line = div().flex_none().flex().map(|line| match axis {
        Axis::Horizontal => line.w(gpui::px(1.0)).h_full().items_center(),
        Axis::Vertical => line.h(gpui::px(1.0)).w_full().justify_center(),
    });
    match look {
        SashLook::Grip => {
            if !hovered {
                return line.into_any_element();
            }
            let thin = px_to_rems(2.0).to_pixels(rem);
            let long = px_to_rems(40.0).to_pixels(rem);
            let pill = div().flex_none().rounded_full().bg(if held {
                colors.accent
            } else {
                colors.fg.opacity(0.22)
            });
            let pull = (thin - gpui::px(1.0)) * -0.5;
            let pill = match axis {
                Axis::Horizontal => pill.w(thin).h(long).ml(pull),
                Axis::Vertical => pill.h(thin).w(long).mt(pull),
            };
            line.child(pill).into_any_element()
        }
        SashLook::Line { snapped } => {
            let (color, thickness) = if snapped {
                (colors.focus, gpui::px(2.0))
            } else if hovered {
                (colors.focus, gpui::px(1.0))
            } else {
                (colors.border, gpui::px(1.0))
            };
            line.child(across(axis, div().flex_none().bg(color), thickness))
                .into_any_element()
        }
        SashLook::Channel {
            extent,
            hover,
            held: held_color,
        } => {
            let band = across(axis, div().flex_none(), extent)
                .when(hovered && !held, |el| el.bg(hover))
                .when(held, |el| el.bg(held_color));
            line.child(band).into_any_element()
        }
    }
}
