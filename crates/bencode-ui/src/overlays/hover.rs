//! BenCode's hover card on Kit's `HoverCard`.

use std::time::Duration;

use gpui::component::hover_card::HoverCard;
use gpui::{Anchor, App, ElementId, IntoElement, ParentElement, Styled, Window, div};

use crate::primitives::frost;
use crate::theme::{ActiveTheme, Elevation, Radius, TextSize};

/// How long the pointer rests on the trigger before the card opens.
const OPEN: Duration = Duration::from_millis(500);
/// How long the card waits after the pointer leaves, so it can cross the gap.
const LINGER: Duration = Duration::from_millis(200);

/// A card that opens once the pointer rests on `trigger` and stays while
/// the pointer is on either. It keeps the floating-list surface BenCode drew
/// before Kit: left-aligned under the trigger with no gap, a 1px border, the
/// large radius, frosted glass and 16px padding.
///
/// Kit places it by corner and clamps it into the window; it does not flip
/// above a trigger near the bottom edge.
pub fn hover_card<E: IntoElement + 'static>(
    id: impl Into<ElementId>,
    trigger: impl IntoElement + 'static,
    content: impl Fn(&mut Window, &mut App) -> E + 'static,
    cx: &App,
) -> HoverCard {
    let theme = cx.theme();
    let colors = &theme.colors;
    let radius = theme.radius(Radius::Lg);
    let overlay = colors.overlay;
    // Kit's content root clips its children, so the border, radius and
    // shadow go on the root itself; the frost and padding sit inside.
    HoverCard::new(id)
        .anchor(Anchor::TopLeft)
        .appearance(false)
        .open_delay(OPEN)
        .close_delay(LINGER)
        .trigger(trigger)
        .top_0()
        .rounded(radius)
        .border_1()
        .border_color(colors.border)
        .shadow(theme.elevation(Elevation::Floating))
        .text_size(theme.text_size(TextSize::Sm))
        .content(move |_, window, cx| {
            div()
                .relative()
                .child(frost::popover(
                    radius.to_pixels(window.rem_size()) - gpui::px(1.0),
                    overlay,
                    cx,
                ))
                .child(div().relative().p_4().child(content(window, cx)))
        })
}
