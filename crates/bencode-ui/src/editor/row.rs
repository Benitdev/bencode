use gpui::{AnyElement, Context, InteractiveElement, IntoElement, Styled, Window, div};

use super::{layout::Row, state::CodeEditor};

/// How far a faded line recedes.
const FADED: f32 = 0.35;

impl CodeEditor {
    /// Row `ix` as the list draws it.
    pub(crate) fn row(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let base = div()
            .id(("editor-row", ix))
            .w_full()
            .h(self.frame.line)
            .flex()
            .on_scroll(cx.listener(|editor, event, _, cx| editor.wheel(event, cx)));
        let caret = self.buffer.line_of(self.primary().head);
        let base = match self.frame.rows[ix] {
            Row::Line(line) => base.debug_selector(move || format!("editor-line-{line}")),
            Row::Room => base,
        };
        match self.frame.rows[ix] {
            Row::Line(line) if self.options.focus_line && line != caret => {
                self.line_row(base.opacity(FADED), ix, line, window, cx)
            }
            Row::Line(line) => self.line_row(base, ix, line, window, cx),
            Row::Room => base.into_any_element(),
        }
    }
}
