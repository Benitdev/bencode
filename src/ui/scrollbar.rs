//! Scroll bars as MonoCode's WebView shows them on macOS: native ones
//! (`index.css` styles scroll bars only off the Mac), so they follow System
//! Settings › Appearance › "Show scroll bars". With a mouse, or "Always",
//! the bar is the legacy one: always there. With a
//! trackpad it is an overlay thumb that shows while the view scrolls, then
//! fades. GPUI draws no scroll bars, so scrolling views add a `ScrollBar`
//! over their right edge.

use bencode_ui::theme::ActiveTheme;
use gpui::base::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use gpui::prelude::*;
use gpui::{
    App, Bounds, ElementId, ListState, Pixels, Point, ScrollHandle, Size, UniformListScrollHandle,
    Window, div,
};
use std::{cell::Cell, rc::Rc};

use crate::ui::scale::px;

/// How the system draws scroll bars (`NSScroller.preferredScrollerStyle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Always there, beside the content.
    Legacy,
    /// Over the content while it scrolls.
    Overlay,
}

/// The system's scroll bar style now; it changes as a mouse is plugged in
/// or the setting moves, so it is read each frame (a cached class value).
// objc 0.2's `msg_send!` expands to a `cargo-clippy` feature check.
#[allow(unexpected_cfgs)]
pub fn system_style() -> Style {
    #[cfg(target_os = "macos")]
    {
        use objc::{class, msg_send, sel, sel_impl};
        // SAFETY: a class method of AppKit's `NSScroller` with no arguments,
        // returning `NSScrollerStyle` (an `NSInteger`); GPUI renders on the
        // main thread.
        let style: isize = unsafe { msg_send![class!(NSScroller), preferredScrollerStyle] };
        if style == 0 {
            return Style::Legacy;
        }
    }
    Style::Overlay
}

/// `NSScroller`'s legacy width, and the knob inside it.
const TRACK: f32 = 15.0;
const KNOB: f32 = 7.0;
/// An overlay knob under the pointer widens, as AppKit's does.
const KNOB_HOVER: f32 = 11.0;
const KNOB_MIN: f32 = 20.0;
/// Room a scroll view keeps at its right edge for its bar: WebKit
/// (`overflow: auto`) lays a legacy bar beside the content, and only while
/// the content overflows; an overlay bar goes over it. The extent is the
/// last layout's, so the room follows a change one frame later.
pub fn gutter(source: impl Into<ScrollSource>) -> Pixels {
    match system_style() {
        Style::Legacy if source.into().reach() > px(0.5) => px(TRACK),
        _ => Pixels::ZERO,
    }
}

/// What scrolls: a scrolling `div` (or `uniform_list`), or a `list`.
#[derive(Clone)]
pub enum ScrollSource {
    Div(ScrollHandle),
    List(ListState),
}

impl From<&ScrollHandle> for ScrollSource {
    fn from(handle: &ScrollHandle) -> Self {
        Self::Div(handle.clone())
    }
}

impl From<&ListState> for ScrollSource {
    fn from(list: &ListState) -> Self {
        Self::List(list.clone())
    }
}

impl From<&UniformListScrollHandle> for ScrollSource {
    fn from(handle: &UniformListScrollHandle) -> Self {
        Self::Div(handle.0.borrow().base_handle.clone())
    }
}

impl ScrollSource {
    fn handle(&self) -> &dyn ScrollbarHandle {
        match self {
            Self::Div(handle) => handle,
            Self::List(list) => list,
        }
    }
    fn reach(&self) -> Pixels {
        self.handle().content_size().height - self.handle().viewport_bounds().size.height
    }
}

// Kit sends absolute offsets for track clicks. AppKit pages toward the
// click and only follows the pointer when the user grabs the thumb.
#[derive(Clone)]
struct PagedScroll {
    source: ScrollSource,
    dragging: Rc<Cell<bool>>,
}

fn page_offset(current: Pixels, target: Pixels, view: Pixels, reach: Pixels) -> Pixels {
    let page = (view - px(20.)).max(Pixels::ZERO);
    let next = if target < current {
        current - page
    } else if target > current {
        current + page
    } else {
        current
    };
    next.clamp(-reach.max(Pixels::ZERO), Pixels::ZERO)
}

impl ScrollbarHandle for PagedScroll {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.source.handle().viewport_bounds()
    }
    fn content_size(&self) -> Size<Pixels> {
        self.source.handle().content_size()
    }
    fn offset(&self) -> Point<Pixels> {
        self.source.handle().offset()
    }
    fn set_offset(&self, mut offset: Point<Pixels>) {
        let current = self.offset();
        offset.x = current.x;
        if !self.dragging.get() {
            offset.y = page_offset(
                current.y,
                offset.y,
                self.viewport_bounds().size.height,
                self.source.reach(),
            );
        }
        self.source.handle().set_offset(offset);
    }
    fn start_drag(&self) {
        self.dragging.set(true);
        self.source.handle().start_drag();
    }
    fn end_drag(&self) {
        self.dragging.set(false);
        self.source.handle().end_drag();
    }
}

/// `scroller`, a scrolling element that fills its frame, with its bar: the
/// frame takes the scroller's place in a flex column. The bar cannot be the
/// scroller's own child, which would scroll with the content.
pub fn framed(
    id: impl Into<ElementId>,
    source: impl Into<ScrollSource>,
    scroller: impl IntoElement,
) -> gpui::Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h_0()
        .min_w_0()
        .child(scroller)
        .child(ScrollBar::new(id, source))
}

/// A scrolling `div` with its bar, for views that keep no scroll handle of
/// their own: the handle lives in the element's state.
#[derive(IntoElement)]
pub struct Scrolled {
    id: ElementId,
    scroller: gpui::Stateful<gpui::Div>,
    /// The scroller's own right padding, when its rows reach the edge and
    /// it keeps the bar's room beside them.
    gutter: Option<Pixels>,
}

impl Scrolled {
    /// `scroller` scrolls (`overflow_y_scroll`) and fills its frame.
    pub fn new(id: impl Into<ElementId>, scroller: gpui::Stateful<gpui::Div>) -> Self {
        Self {
            id: id.into(),
            scroller,
            gutter: None,
        }
    }

    /// Keeps `gutter()` at the scroller's right, on top of its own `padding`
    /// (which this sets, so the scroller must not set its right padding).
    pub fn gutter(mut self, padding: Pixels) -> Self {
        self.gutter = Some(padding);
        self
    }
}

impl RenderOnce for Scrolled {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = window
            .use_keyed_state((self.id.clone(), "scroll"), cx, |_, _| ScrollHandle::new())
            .read(cx)
            .clone();
        let scroller = match self.gutter {
            Some(padding) => self.scroller.pr(padding + gutter(&handle)),
            None => self.scroller,
        };
        framed(self.id, &handle, scroller.track_scroll(&handle))
    }
}

/// The vertical scroll bar of `source`, along the right edge of the nearest
/// `relative()` ancestor, which should be the scroll view's frame.
#[derive(IntoElement)]
pub struct ScrollBar {
    id: ElementId,
    source: ScrollSource,
}

impl ScrollBar {
    pub fn new(id: impl Into<ElementId>, source: impl Into<ScrollSource>) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
        }
    }
}

impl RenderOnce for ScrollBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let dragging = window
            .use_keyed_state((self.id.clone(), "dragging"), cx, |_, _| {
                Rc::new(Cell::new(false))
            })
            .read(cx)
            .clone();
        let handle = PagedScroll {
            source: self.source,
            dragging,
        };
        let overlay = system_style() == Style::Overlay;
        let fg = cx.theme().colors.fg;
        let track = |style: gpui::base::ScrollbarTrackStyle| {
            style
                .width(px(TRACK))
                .bg(gpui::transparent_black())
                .border_color(gpui::transparent_black())
        };
        let thumb = |style: gpui::base::ScrollbarThumbStyle, active: bool| {
            let width = if overlay && active { KNOB_HOVER } else { KNOB };
            let opacity = if active {
                0.5
            } else if overlay {
                0.4
            } else {
                0.32
            };
            style
                .width(px(width))
                .inset(px((TRACK - width) / 2.))
                .min_length(px(KNOB_MIN))
                .radius(px(width / 2.))
                .bg(fg.opacity(opacity))
        };
        Scrollbar::vertical(&handle)
            .id(self.id)
            .mode(if overlay {
                ScrollbarMode::Scrolling
            } else {
                ScrollbarMode::Always
            })
            .styles(|s| {
                s.track(track)
                    .track_hover(track)
                    .track_active(track)
                    .thumb(|t| thumb(t, false))
                    .thumb_hover(|t| thumb(t, true))
                    .thumb_active(|t| thumb(t, true))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn track_clicks_page_and_clamp_at_both_ends() {
        let page = |at, to| page_offset(px(at), px(to), px(120.), px(450.));
        assert_eq!(page(-150., -430.), px(-250.));
        assert_eq!(page(-150., -149.), px(-50.));
        assert_eq!(page(-12., 0.), Pixels::ZERO);
        assert_eq!(page(-430., -450.), px(-450.));
    }
}
