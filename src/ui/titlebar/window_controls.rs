//! Windows' caption buttons. The window is created with a transparent title
//! bar (as on macOS, where AppKit keeps the traffic lights), so on Windows
//! the app draws Minimize, Maximize / Restore and Close itself, at the
//! title bar's right edge, the way Windows 11 lays them out.
//!
//! Each button is a `WindowControlArea`: GPUI answers Windows' hit test with
//! `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`, so the system presses them,
//! shows Snap Layouts over Maximize, and sends Close through the window's
//! close handler.

use bencode_ui::theme::ActiveTheme;
use gpui::{
    Context, Hsla, InteractiveElement, IntoElement, ParentElement, Styled, Window,
    WindowControlArea, div, prelude::*, rgb,
};

use crate::app::BenCodeApp;
use crate::ui::scale::px;

/// Windows 11's caption button width.
const BUTTON_WIDTH: f32 = 46.0;
/// Segoe MDL2 Assets ships with Windows 10 and 11; Fluent Icons uses the
/// same code points.
const GLYPH_FONT: &str = "Segoe MDL2 Assets";
const MINIMIZE: &str = "\u{E921}";
const MAXIMIZE: &str = "\u{E922}";
const RESTORE: &str = "\u{E923}";
const CLOSE: &str = "\u{E8BB}";
/// The close button's hover red (Windows 11).
const CLOSE_HOVER: u32 = 0xC42B1C;

impl BenCodeApp {
    pub(super) fn render_window_controls(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let fg = cx.theme().colors.fg;
        let hover = Hsla { a: 0.08, ..fg };
        let pressed = Hsla { a: 0.05, ..fg };
        let button = |id: &'static str, glyph: &'static str, area: WindowControlArea| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(BUTTON_WIDTH))
                .h_full()
                .font_family(GLYPH_FONT)
                .text_size(px(10.0))
                .text_color(fg)
                .window_control_area(area)
                .child(glyph)
        };
        let max_glyph = if window.is_maximized() {
            RESTORE
        } else {
            MAXIMIZE
        };
        div()
            .flex()
            .flex_none()
            .items_stretch()
            .h_full()
            .child(
                button("window-minimize", MINIMIZE, WindowControlArea::Min)
                    .hover(move |style| style.bg(hover))
                    .active(move |style| style.bg(pressed)),
            )
            .child(
                button("window-maximize", max_glyph, WindowControlArea::Max)
                    .hover(move |style| style.bg(hover))
                    .active(move |style| style.bg(pressed)),
            )
            .child(
                button("window-close", CLOSE, WindowControlArea::Close)
                    .hover(|style| style.bg(rgb(CLOSE_HOVER)).text_color(gpui::white()))
                    .active(|style| style.bg(rgb(CLOSE_HOVER)).text_color(gpui::white())),
            )
    }
}
