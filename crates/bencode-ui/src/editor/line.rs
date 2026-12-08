use std::cell::OnceCell;
use std::ops::Range;

use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Stateful, Styled, StyledText, Window, div,
    prelude::*,
};

use super::{
    cursor::Selection,
    keys::{Copy, Cut, Paste, Redo, SelectAll, Undo},
    layout::{Shown, stack},
    measure::Measured,
    state::{CodeEditor, CursorShape},
};
use crate::{
    menus::{Menu, MenuItem, PointMenu, editing_keys, run_on},
    theme::{ActiveTheme, Radius},
};

impl CodeEditor {
    /// A line's own styles: syntax colors, rainbow brackets, problems, washes, matches and the matched pair.
    pub(super) fn styles(
        &self,
        line: usize,
        cx: &Context<Self>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let colors = &cx.theme().colors;
        let range = self.row_range(line);
        let local = |span: &Range<usize>| {
            span.start.max(range.start) - range.start..span.end.min(range.end) - range.start
        };
        let touches = |span: &Range<usize>| {
            span.start < range.end.max(range.start + 1) && range.start < span.end
        };
        let mut spans = self.line_colors_cached(line, cx);
        // Offsets found in an older text are left out.
        let fresh = self.frame.stamp == self.buffer.stamp();
        if fresh {
            let bracket_start = self
                .frame
                .brackets
                .partition_point(|bracket| bracket.offset < range.start);
            for bracket in &self.frame.brackets[bracket_start..] {
                if bracket.offset >= range.end {
                    break;
                }
                let at = bracket.offset - range.start;
                let color = if self.options.rainbow {
                    colors.chart[bracket.depth % 3 % colors.chart.len()]
                } else {
                    colors.syntax.punctuation
                };
                spans.retain(|(span, _)| *span != (at..at + 1));
                spans.push((at..at + 1, color.into()));
            }
            let occ_start = self
                .frame
                .occurrences
                .partition_point(|span| span.end <= range.start);
            for span in &self.frame.occurrences[occ_start..] {
                if span.start >= range.end.max(range.start + 1) {
                    break;
                }
                if touches(span) {
                    spans.push((
                        local(span),
                        HighlightStyle {
                            background_color: Some(colors.selection.opacity(0.45)),
                            ..HighlightStyle::default()
                        },
                    ));
                }
            }
            if let Some((open, close)) = self.frame.matched {
                for at in [open, close].into_iter().filter(|at| range.contains(at)) {
                    let at = at - range.start;
                    spans.push((
                        at..at + 1,
                        HighlightStyle {
                            background_color: Some(colors.active),
                            font_weight: Some(FontWeight::BOLD),
                            ..HighlightStyle::default()
                        },
                    ));
                }
            }
        }
        stack(spans)
    }

    /// The columns guides stand at on a line: every tab stop inside its indent, or the next line's when it is blank.
    fn guides(&self, line: usize) -> Vec<usize> {
        let indent = (line..self.buffer.lines())
            .find(|at| !self.buffer.line(*at).trim().is_empty())
            .map_or(0, |at| self.buffer.indent(at));
        (0..indent).step_by(self.options.tab).collect()
    }

    /// Dots for spaces, arrows for tabs; other characters hidden.
    fn whitespace(&self, line: usize, cx: &Context<Self>) -> StyledText {
        let text = self.row_text(line);
        let notes = self.notes(line, cx);
        let hidden = HighlightStyle {
            color: Some(gpui::transparent_black()),
            ..HighlightStyle::default()
        };
        let (mut out, mut hide) = (String::new(), Vec::new());
        let mut note = notes.iter().peekable();
        for (at, ch) in text.char_indices() {
            let start = out.len();
            while let Some((_, words, _)) = note.next_if(|(place, ..)| *place <= at) {
                out.push_str(words);
            }
            match ch {
                ' ' | '\t' => {
                    hide.push((start..out.len(), hidden));
                    out.push(if ch == ' ' { '·' } else { '→' });
                }
                _ => {
                    out.push(ch);
                    hide.push((start..out.len(), hidden));
                }
            }
        }
        hide.retain(|(range, _)| !range.is_empty());
        StyledText::new(out).with_highlights(hide)
    }

    pub(crate) fn line_row(
        &self,
        base: Stateful<gpui::Div>,
        row: usize,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (
            selection_bg,
            border_color,
            border_strong,
            focus_color,
            fg_subtle,
            hover_color,
            fg_muted,
            variable_color,
            unfold_radius,
            caret_width,
            mono_family,
        ) = {
            let theme = cx.theme();
            let colors = &theme.colors;
            (
                colors.selection,
                colors.border,
                colors.border_strong,
                colors.focus,
                colors.fg_subtle,
                colors.hover,
                colors.fg_muted,
                colors.syntax.variable,
                theme.radius(Radius::Sm),
                theme.caret_width().to_pixels(window.rem_size()),
                theme.mono_family.clone(),
            )
        };
        let (advance, height) = (self.frame.advance, self.frame.line);
        let text = self.row_text(line);
        let range = self.row_range(line);
        let shown = Shown::new(text, self.notes(line, cx), self.styles(line, cx));
        let measured = OnceCell::new();
        let measure = || {
            measured.get_or_init(|| {
                Measured::new(
                    &shown,
                    mono_family.clone(),
                    self.metrics.size,
                    advance,
                    window,
                )
            })
        };
        // Text where laid out; rulers and guides on grid; both panned.
        let pan = self.pan.x;
        let x = |column: usize| advance + measure().x(column) - pan;
        let left = advance - pan;
        let grid = |column: usize| advance * (column + 1) as f32 - pan;
        let focused = self.focus.is_focused(window);
        let primary = self.primary();
        let current = primary.is_empty() && self.buffer.line_of(primary.head) == line;
        let column_of =
            |offset: usize| shown.column(text, self.buffer.point(offset).1.min(text.len()));
        let selections: Vec<_> = self
            .selections
            .iter()
            .filter_map(|selection| {
                let span = selection.range();
                if span.is_empty() || span.end < range.start || span.start > range.end {
                    return None;
                }
                let start = if span.start <= range.start {
                    0
                } else {
                    column_of(span.start)
                };
                let past = span.end > range.end;
                let end = if past {
                    column_of(range.end) + 1
                } else {
                    column_of(span.end)
                };
                (end > start).then(|| {
                    div()
                        .absolute()
                        .top_0()
                        .left(x(start))
                        .w(x(end) - x(start))
                        .h(height)
                        .bg(if focused {
                            selection_bg
                        } else {
                            selection_bg.opacity(0.5)
                        })
                })
            })
            .collect();
        let active = self.frame.active_fold;
        let guides = if self.options.guides {
            self.guides(line)
        } else {
            Default::default()
        };
        let rulers = self.options.rulers.iter().map(|column| {
            div()
                .absolute()
                .top_0()
                .left(grid(*column))
                .h(height)
                .w_0()
                .border_l_1()
                .border_color(border_color.opacity(0.6))
        });
        let guides = guides.into_iter().map(|column| {
            let strong = active == Some(column);
            div()
                .absolute()
                .top_0()
                .left(grid(column))
                .h(height)
                .w_0()
                .border_l_1()
                .border_color(if strong {
                    border_strong
                } else {
                    border_color.opacity(0.6)
                })
        });
        let carets: Vec<_> = self
            .selections
            .iter()
            .filter(|selection| self.buffer.line_of(selection.head) == line)
            .filter(|_| focused && self.caret_on)
            .map(|selection| {
                let column = column_of(selection.head);
                let (caret_left, wide) = (x(column), x(column + 1) - x(column));
                let mark = div().absolute().left(caret_left);
                match self.options.cursor {
                    CursorShape::Line => mark.top_0().w(caret_width).h(height).bg(focus_color),
                    CursorShape::Block => {
                        mark.top_0().w(wide).h(height).bg(focus_color.opacity(0.35))
                    }
                    CursorShape::Underline => mark
                        .top(height - caret_width * 1.5)
                        .w(wide)
                        .h(caret_width * 1.5)
                        .bg(focus_color),
                }
            })
            .collect();
        let dots = self.options.whitespace.then(|| {
            div()
                .absolute()
                .top_0()
                .left(left)
                .h(height)
                .line_height(height)
                .whitespace_nowrap()
                .text_color(fg_subtle.opacity(0.6))
                .child(self.whitespace(line, cx))
        });
        let folded = self.folded.contains(&line).then(|| {
            let entity = cx.entity();
            div()
                .id(("unfold", line))
                .absolute()
                .top_0()
                .left(x(shown.text.chars().count() + 1))
                .h(height)
                .flex()
                .items_center()
                .child(
                    div()
                        .px_1()
                        .rounded(unfold_radius)
                        .bg(hover_color)
                        .text_color(fg_muted)
                        .line_height(height * 0.8)
                        .child("⋯"),
                )
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.prevent_default();
                    entity.update(cx, |editor, cx| editor.toggle_fold(line, cx));
                })
        });
        let code = div()
            .id(("code", row))
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .when(current && focused, |code| code.bg(hover_color))
            .children(selections)
            .children(guides)
            .children(rulers)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(left)
                    .h(height)
                    .line_height(height)
                    .whitespace_nowrap()
                    .text_color(variable_color)
                    .child(StyledText::new(shown.text).with_highlights(shown.styles)),
            )
            .children(dots)
            .children(folded)
            .children(carets)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                    editor.press(line, event, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                    editor.secondary_press(line, event, window, cx)
                }),
            )
            .on_mouse_move(
                cx.listener(move |editor, event: &MouseMoveEvent, window, cx| {
                    editor.drag(line, event, window, cx)
                }),
            );
        base.child(self.gutter(line, row, cx))
            .child(code)
            .into_any_element()
    }

    /// A press on a line: one caret, a word on a double press, the line on a triple; Shift extends, Alt adds a caret.
    pub(crate) fn press(
        &mut self,
        line: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some(at) = self.offset_in(line, event.position.x, window, cx) else {
            return;
        };
        let chosen = match event.click_count {
            2 => {
                let word = self.buffer.word_at(at);
                vec![Selection {
                    anchor: word.start,
                    head: word.end,
                    goal: None,
                }]
            }
            3.. => {
                let range = self.buffer.line_range(line);
                vec![Selection {
                    anchor: range.start,
                    head: self.buffer.next(range.end),
                    goal: None,
                }]
            }
            _ if event.modifiers.shift => {
                let mut all = self.selections.clone();
                let primary = all.last_mut().expect("an editor keeps a cursor");
                primary.head = at;
                primary.goal = None;
                all
            }
            _ if event.modifiers.alt => {
                let mut all = self.selections.clone();
                all.push(Selection::caret(at));
                all
            }
            _ => {
                self.dragging = true;
                vec![Selection::caret(at)]
            }
        };
        self.set_selections(chosen, cx);
    }

    /// A right press keeps a selection it lands in.
    pub(crate) fn secondary_press(
        &mut self,
        line: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some(at) = self.offset_in(line, event.position.x, window, cx) else {
            return;
        };
        let held = (self.selections.iter()).any(|selection| {
            let range = selection.range();
            !range.is_empty() && (range.start..=range.end).contains(&at)
        });
        if !held {
            self.set_selections(vec![Selection::caret(at)], cx);
        }
        if let Some(open) = self.menu.take() {
            open.close(window, cx);
        }
        let menu = self.editing_menu(cx.read_from_clipboard().is_some());
        self.menu = Some(PointMenu::open(menu, event.position, cx));
        cx.stop_propagation();
    }

    /// Undo and Redo, Cut, Copy, Paste and Select All, as far as this editor
    /// allows.
    pub(crate) fn editing_menu(&self, clipboard: bool) -> Menu {
        let row = |label: &'static str, key: &str, enabled: bool| {
            MenuItem::new(label)
                .keys(editing_keys(key))
                .disabled(!enabled)
        };
        let selected = self.selections.iter().any(|s| !s.range().is_empty());
        let editable = !self.options.read_only;
        Menu::new()
            .item(row("Undo", "z", editable).on_click(run_on(&self.focus, Undo)))
            .item(row("Redo", "shift-z", editable).on_click(run_on(&self.focus, Redo)))
            .separator()
            .item(row("Cut", "x", editable && selected).on_click(run_on(&self.focus, Cut)))
            .item(row("Copy", "c", selected).on_click(run_on(&self.focus, Copy)))
            .item(row("Paste", "v", editable && clipboard).on_click(run_on(&self.focus, Paste)))
            .separator()
            .item(row("Select All", "a", true).on_click(run_on(&self.focus, SelectAll)))
    }

    /// A drag over a line stretches the primary selection to where the pointer is.
    pub(crate) fn drag(
        &mut self,
        line: usize,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging || !event.dragging() {
            return;
        }
        let Some(at) = self.offset_in(line, event.position.x, window, cx) else {
            return;
        };
        let mut all = self.selections.clone();
        let primary = all.last_mut().expect("an editor keeps a cursor");
        if primary.head == at {
            return;
        }
        primary.head = at;
        primary.goal = None;
        self.set_selections(all, cx);
    }
}
