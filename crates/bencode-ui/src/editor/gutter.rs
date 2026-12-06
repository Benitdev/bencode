use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    Styled, div, prelude::*,
};

use super::state::{CodeEditor, LineNumbers};
use crate::{primitives::Disclosure, theme::ActiveTheme};

impl CodeEditor {
    /// Columns the gutter spans: a slot for a breakpoint, the number, a fold chevron and the margin bar.
    pub(crate) fn gutter_columns(&self) -> usize {
        match self.options.numbers {
            LineNumbers::Hidden => 5,
            _ => self.digits() + 6,
        }
    }

    /// Columns the numbers take: none when hidden.
    fn digits(&self) -> usize {
        match self.options.numbers {
            LineNumbers::Hidden => 0,
            _ => self.buffer.lines().to_string().len().max(2),
        }
    }

    fn number(&self, line: usize) -> SharedString {
        let current = self.buffer.line_of(self.primary().head);
        match self.options.numbers {
            LineNumbers::Hidden => SharedString::default(),
            LineNumbers::Relative if line != current => line.abs_diff(current).to_string().into(),
            _ => (line + 1).to_string().into(),
        }
    }

    /// The gutter cell for a line row.
    pub(crate) fn gutter(&self, line: usize, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let advance = self.frame.advance;
        let digits = self.digits();
        let frame = || {
            div()
                .flex_none()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
        };
        let base = div()
            .id(("gutter", row))
            .flex_none()
            .w(advance * self.gutter_columns() as f32)
            .h_full()
            .flex()
            .items_center()
            .text_color(colors.fg_subtle);
        let current = self.buffer.line_of(self.primary().head) == line;
        let breakpoint = self.marks.breakpoints.contains(&line);
        let slot = if breakpoint {
            div()
                .size(advance * 1.1)
                .rounded_full()
                .bg(colors.danger)
                .into_any_element()
        } else {
            div().into_any_element()
        };
        let opens = self.frame.folds.iter().any(|(header, _)| *header == line);
        let folded = self.folded.contains(&line);
        let chevron = opens.then(|| Disclosure::new(("fold", line), !folded).into_any_element());
        let entity = cx.entity();
        let toggle = entity.clone();
        let number = self.number(line);
        base.child(
            frame()
                .id(("breakpoint", line))
                .w(advance * 2.0)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.prevent_default();
                    entity.update(cx, |editor, cx| editor.toggle_breakpoint(line, cx));
                })
                .child(slot),
        )
        .when(digits > 0, |gutter| {
            gutter.child(
                div()
                    .w(advance * digits as f32)
                    .text_right()
                    // Snapped to device pixels, the box can run short.
                    .whitespace_nowrap()
                    .when(current, |number| number.text_color(colors.fg))
                    .child(number),
            )
        })
        .child(
            frame()
                .id(("chevron", line))
                .w(advance * 2.0)
                .when(opens, |slot| {
                    slot.cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            window.prevent_default();
                            toggle.update(cx, |editor, cx| editor.toggle_fold(line, cx));
                        })
                })
                .children(chevron),
        )
        .child(div().flex_none().w_0p5().h_full())
        .into_any_element()
    }
}
