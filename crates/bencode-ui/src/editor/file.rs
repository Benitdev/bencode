//! Kit owns the editable document, key handling, IME, layout and undo stack.
//! A read-only snapshot feeds the app's save, preview and definition APIs.
use super::{buffer::Buffer, highlight, keys, lexer, syntax};
use crate::theme::{ActiveTheme, Fill, Syntax, TextSize, Tone as _};
use gpui::component::input::{
    Editor, EditorState, GutterStyle, InputEvent, TextDecoration, TextDecorationCollection,
};
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, SharedString, Styled,
    Task, Window, div, px, relative,
};
use std::{ops::Range, sync::Arc};

/// A note set after the code at an offset, such as a line's blame.
#[derive(Clone, Debug, PartialEq)]
pub struct InlayHint {
    pub offset: usize,
    pub text: SharedString,
}

/// The primary cursor and the text it holds: `head` moves, `anchor` stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    fn caret(at: usize) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// What the editor tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorEvent {
    Changed,
}

pub struct FileEditor {
    state: Entity<EditorState>,
    buffer: Arc<Buffer>,
    primary: Selection,
    hint: Option<InlayHint>,
    decorations: TextDecorationCollection,
    coloring: Option<Task<()>>,
    folds: Vec<(usize, usize)>,
    reload: bool,
    /// Where the view stood before a reload, to stay there.
    stay: Option<gpui::Point<gpui::Pixels>>,
    /// The colors the highlighter was made with.
    colors: Syntax,
    origin: std::rc::Rc<std::cell::Cell<gpui::Point<gpui::Pixels>>>,
}

impl EventEmitter<EditorEvent> for FileEditor {}
impl Focusable for FileEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }
}

impl FileEditor {
    pub fn new(
        text: &str,
        language: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = cx.theme().colors.syntax.clone();
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .folding(true)
                .smart_indent(true)
                .searchable(true)
                .soft_wrap(false)
                .default_value(text.to_owned());
            state.set_highlighter_factory(highlight::factory(colors.clone()), cx);
            state
        });
        let decorations = state.update(cx, |state, cx| {
            state.create_decorations_collection(vec![], cx)
        });
        cx.subscribe(&state, |this, editor, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && !this.reload {
                let text = editor.read(cx).text().to_string();
                if text != this.text() {
                    this.buffer = Arc::new(Buffer::new(text));
                    // Kit may notify selection observers before emitting Change.
                    this.sync_selection(editor.read(cx));
                    this.hint = None;
                    this.folds.clear();
                    this.highlight(cx);
                    cx.emit(EditorEvent::Changed);
                    cx.notify();
                }
            }
        })
        .detach();
        cx.observe(&state, |this, state, cx| {
            if this.reload {
                return;
            }
            this.sync_selection(state.read(cx));
            cx.notify();
        })
        .detach();
        let mut editor = Self {
            state,
            buffer: Arc::new(Buffer::new(text)),
            primary: Selection::caret(0),
            hint: None,
            decorations,
            coloring: None,
            folds: vec![],
            reload: false,
            stay: None,
            colors,
            origin: Default::default(),
        };
        editor.highlight(cx);
        editor
    }

    fn sync_selection(&mut self, state: &EditorState) {
        if state.is_composing() {
            return;
        }
        let range = state.selected_range();
        if !self.text().is_char_boundary(range.start) || !self.text().is_char_boundary(range.end) {
            return;
        }
        let (anchor, head) = if state.is_selection_reversed() {
            (range.end, range.start)
        } else {
            (range.start, range.end)
        };
        self.primary = Selection { anchor, head };
    }

    fn highlight(&mut self, cx: &mut Context<Self>) {
        let source = self.buffer.clone();
        self.coloring = Some(cx.spawn(async move |this, cx| {
            // Coalesce typing bursts before scanning for the optional overlays.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let result = cx
                .background_executor()
                .spawn(async move { (syntax::folds(&source), syntax::brackets(&source)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let (folds, brackets) = result;
                this.folds = folds;
                let syntax = &cx.theme().colors.syntax;
                let palette = [syntax.function, syntax.keyword, syntax.type_name];
                let marks = brackets
                    .into_iter()
                    .map(|b| {
                        TextDecoration::new(b.offset..b.offset + 1, palette[b.depth % 3].into())
                    })
                    .collect();
                this.decorations.set(marks, cx);
                cx.notify();
            });
        }));
    }

    fn select_next(&mut self, _: &keys::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.reload {
            return;
        }
        self.state.update(cx, |state, cx| {
            if state.is_composing() {
                return;
            }
            let range = state.selected_range();
            let text = self.text();
            if !text.is_char_boundary(range.start) || !text.is_char_boundary(range.end) {
                return;
            }
            if range.is_empty() {
                state.set_selected_range(self.buffer.word_at(range.start), cx);
                return;
            }
            let Some(needle) = text.get(range.clone()) else {
                return;
            };
            let selections = state.selections();
            let next = text[range.end..]
                .match_indices(needle)
                .map(|(i, _)| range.end + i)
                .chain(text[..range.start].match_indices(needle).map(|(i, _)| i))
                .map(|i| i..i + needle.len())
                .find(|r| {
                    selections
                        .iter()
                        .all(|(s, _)| s.end <= r.start || r.end <= s.start)
                });
            if let Some(next) = next {
                state.add_selection(next, cx);
            }
        });
    }

    fn fold(&mut self, folded: bool, cx: &mut Context<Self>) {
        if self.reload {
            return;
        }
        self.state.update(cx, |state, cx| {
            let line = self.buffer.line_of(self.primary.head);
            if let Some(row) = state
                .fold_candidates()
                .iter()
                .filter(|r| r.start_line <= line && line <= r.end_line)
                .map(|r| r.start_line)
                .max()
            {
                state.set_folded(row, folded, cx);
            }
        });
    }

    fn comment(&mut self, _: &keys::ToggleComment, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::EntityInputHandler as _;
        if self.reload {
            return;
        }
        let state = self.state.read(cx);
        if state.is_composing() || !state.is_editable() {
            return;
        }
        let marker = lexer::lang(&state.language_name()).map_or("//", |lang| lang.marker);
        let mut selections = state.selections();
        let buffer = &self.buffer;
        let text = buffer.text();
        if selections.iter().any(|(s, _)| {
            s.start > s.end || !text.is_char_boundary(s.start) || !text.is_char_boundary(s.end)
        }) {
            return;
        }
        let lines = selections
            .iter()
            .flat_map(|(s, _)| {
                let end = s.end.saturating_sub(1).max(s.start);
                buffer.line_of(s.start)..=buffer.line_of(end)
            })
            .filter(|&i| !buffer.line(i).trim().is_empty())
            .collect::<std::collections::BTreeSet<_>>();
        let Some(indent) = lines.iter().map(|&i| buffer.indent(i)).min() else {
            return;
        };
        let remove = lines
            .iter()
            .all(|&i| buffer.line(i).trim_start().starts_with(marker));
        let start = buffer.line_range(*lines.first().unwrap()).start;
        let end = buffer.line_range(*lines.last().unwrap()).end;
        let mut edited = String::new();
        let mut last = start;
        let mut changes = Vec::new();
        for line in lines {
            let at =
                buffer.line_range(line).start + if remove { buffer.indent(line) } else { indent };
            edited.push_str(&text[last..at]);
            if remove {
                last = at + marker.len();
                if text[last..].starts_with(' ') {
                    last += 1;
                }
                changes.push((at, last, 0));
            } else {
                last = at;
                edited.push_str(marker);
                edited.push(' ');
                changes.push((at, at, marker.len() + 1));
            }
        }
        edited.push_str(&text[last..end]);
        let shift = |at: usize| {
            changes
                .iter()
                .take_while(|(start, _, _)| *start < at)
                .fold(at, |pos, (from, to, added)| {
                    pos + added - (at.min(*to) - from)
                })
        };
        for (s, _) in &mut selections {
            *s = shift(s.start)..shift(s.end);
        }
        self.state.update(cx, |state, cx| {
            state.set_selected_range(start..end, cx);
            state.replace_text_in_range(None, &edited, window, cx);
            state.set_selections(selections, cx);
        });
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }
    pub fn line_count(&self) -> usize {
        self.buffer.lines()
    }

    pub fn primary(&self) -> Selection {
        self.primary
    }
    pub fn position(&self) -> (usize, usize) {
        let (line, col) = self.buffer.point(self.primary.head);
        (line + 1, col + 1)
    }

    /// A watcher may reload a hidden tab without access to its window.
    /// Install the clean snapshot before Kit receives the next input.
    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        let (line, column) = self.buffer.point(self.primary.head);
        self.buffer = Arc::new(Buffer::new(text));
        if !self.reload {
            self.stay = Some(self.state.read(cx).scroll_offset());
        }
        self.reload = true;
        self.primary = Selection::caret(self.buffer.offset_at(line, column));
        self.hint = None;
        self.coloring = None;
        self.folds.clear();
        self.decorations.set(vec![], cx);
        cx.notify();
    }

    pub fn reveal(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.primary = Selection {
            anchor: range.start,
            head: range.end,
        };
        self.stay = None;
        if !self.reload {
            self.state
                .update(cx, |editor, cx| editor.set_selected_range(range, cx));
        }
        cx.notify();
    }

    pub fn set_blame(&mut self, hint: Option<InlayHint>, cx: &mut Context<Self>) {
        self.hint = hint;
        cx.notify();
    }
}

impl Render for FileEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.reload {
            let text = self.text().to_owned();
            let (range, stay) = (self.primary.range(), self.stay.take());
            self.state.update(cx, |state, cx| {
                state.set_value(text, window, cx);
                state.set_selected_range(range, cx);
                if let Some(stay) = stay {
                    state.set_scroll_offset(stay, cx);
                }
            });
            self.reload = false;
            self.highlight(cx);
        }
        if self.colors != cx.theme().colors.syntax {
            self.colors = cx.theme().colors.syntax.clone();
            let factory = highlight::factory(self.colors.clone());
            self.state
                .update(cx, |state, cx| state.set_highlighter_factory(factory, cx));
            // The brackets wear the theme's colors too.
            self.highlight(cx);
        }
        let state = self.state.read(cx);
        let origin = self.origin.clone();
        let this = cx.weak_entity();
        let colors = &cx.theme().colors;
        let code_size = cx.theme().text_size(TextSize::Sm);
        let line_height = state.line_height().unwrap_or(px(20.));
        let note = self.hint.as_ref().and_then(|hint| {
            let rect = state.range_to_bounds(&(hint.offset..hint.offset))?;
            let point = rect.origin - origin.get();
            Some(
                div()
                    .absolute()
                    .left(point.x + px(18.))
                    .top(point.y)
                    .line_height(line_height)
                    .whitespace_nowrap()
                    .text_size(cx.theme().text_size(TextSize::Sm))
                    .text_color(colors.fg_muted)
                    .child(hint.text.clone()),
            )
        });
        let top = state.visible_row_range().map_or(0, |r| r.start);
        let headers = syntax::around(&self.folds, top, 3);
        let has_overlay = self.hint.is_some() || !headers.is_empty();
        // The code is cut off below the headers rather than covered by them:
        // the pane behind may be glass, which no fill matches.
        let covered = line_height * headers.len() as f32;
        let sticky = (!headers.is_empty()).then(|| {
            // Kit measures the text origin inside the padded editor frame.
            let inset = state.input_bounds().origin.x - origin.get().x
                + state.text_origin_offset().unwrap_or_default();
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .border_b_1()
                .border_color(colors.border)
                .children(headers.into_iter().map(|line| {
                    let at = self.buffer.line_range(line).start + self.buffer.indent(line);
                    let state = self.state.clone();
                    div()
                        .id(("header", line))
                        .h(line_height)
                        .pl(inset)
                        .pr_2()
                        .text_color(colors.fg_muted)
                        .text_ellipsis()
                        .line_height(line_height)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(|s| s.bg(colors.fg.fill(Fill::Hover)))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            window.prevent_default();
                            state.update(cx, |state, cx| {
                                state.focus(window, cx);
                                state.set_selected_range(at..at, cx);
                            });
                        })
                        .child(self.buffer.line(line).to_owned())
                }))
        });
        div()
            .key_context("BenCodeFile")
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::comment))
            .on_action(cx.listener(|this, _: &keys::Fold, _, cx| this.fold(true, cx)))
            .on_action(cx.listener(|this, _: &keys::Unfold, _, cx| this.fold(false, cx)))
            .relative()
            .size_full()
            .overflow_hidden()
            .text_size(code_size)
            .text_color(colors.fg)
            .font_weight(gpui::FontWeight::NORMAL)
            .font_family(cx.theme().mono_family.clone())
            .child(
                div()
                    .absolute()
                    .top(covered)
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .top(-covered)
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .child(
                                Editor::new(&self.state)
                                    .appearance(false)
                                    .text_size(code_size)
                                    .gutter_style(
                                        GutterStyle::default()
                                            .with_gap(gpui::rems(0.625))
                                            .with_line_number_color(colors.fg_subtle)
                                            .with_line_number_font_size(
                                                cx.theme().text_size(TextSize::Xs),
                                            ),
                                    )
                                    .h(relative(1.))
                                    .aria_label("Source code")
                                    .accessibility_id("file-editor"),
                            )
                            .children(note),
                    ),
            )
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        if origin.replace(bounds.origin) != bounds.origin && has_overlay {
                            let _ = this.update(cx, |_, cx| cx.notify());
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0(),
            )
            .children(sticky)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{EntityInputHandler as _, TestAppContext, VisualTestContext};

    fn open<'a>(
        text: &'static str,
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<FileEditor>,
        Entity<EditorState>,
        &'a mut VisualTestContext,
    ) {
        cx.update(crate::init_for_tests);
        let (file, cx) = cx.add_window_view(|window, cx| FileEditor::new(text, "rust", window, cx));
        let state = file.read_with(cx, |file, _| file.state.clone());
        cx.update(|window, cx| state.update(cx, |state, cx| state.focus(window, cx)));
        cx.run_until_parked();
        (file, state, cx)
    }

    #[gpui::test]
    fn composition_after_emoji_keeps_the_saved_snapshot_until_commit(cx: &mut TestAppContext) {
        let (file, state, cx) = open("🌱 ", cx);
        cx.update(|window, cx| {
            state.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(Some(3..3), "Vie", None, window, cx);
                input.replace_and_mark_text_in_range(None, "Việ", None, window, cx);
            })
        });
        cx.run_until_parked();
        file.read_with(cx, |file, _| assert_eq!(file.text(), "🌱 "));
        cx.update(|window, cx| {
            state.update(cx, |input, cx| {
                input.replace_text_in_range(None, "Việt", window, cx)
            })
        });
        cx.run_until_parked();
        file.read_with(cx, |file, _| {
            assert_eq!(file.text(), "🌱 Việt");
            assert_eq!(file.position(), (1, 7));
        });
    }

    #[gpui::test]
    fn reload_is_clean_and_first_edit_reaches_the_file(cx: &mut TestAppContext) {
        let (file, _, cx) = open("old", cx);
        let edits = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = edits.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&file, move |_, _: &EditorEvent, _| {
                count.set(count.get() + 1)
            })
        });
        file.update(cx, |file, cx| {
            file.set_text("one\ntwo".into(), cx);
            file.reveal(4..7, cx);
        });
        cx.run_until_parked();
        assert_eq!(edits.get(), 0);
        cx.simulate_keystrokes("x");
        cx.run_until_parked();
        file.read_with(cx, |file, _| assert_eq!(file.text(), "one\nx"));
        assert_eq!(edits.get(), 1);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        });
        cx.run_until_parked();
        file.read_with(cx, |file, _| assert_eq!(file.text(), "one\ntwo"));
    }

    #[gpui::test]
    fn a_reload_stays_where_the_reader_was(cx: &mut TestAppContext) {
        let text = "let value = 1;\n".repeat(2_000);
        let (file, state, cx) = open("", cx);
        file.update(cx, |file, cx| {
            file.set_text(text.clone(), cx);
            file.reveal(19..19, cx);
        });
        cx.run_until_parked();
        state.update(cx, |state, cx| {
            state.set_scroll_offset(gpui::point(px(0.), px(-8_000.)), cx)
        });
        cx.run_until_parked();
        let top = |cx: &mut VisualTestContext| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            state.read_with(cx, |state, _| state.visible_row_range().unwrap().start)
        };
        let before = top(cx);
        assert!(before > 100);
        file.update(cx, |file, cx| file.set_text(format!("{text}// more\n"), cx));
        cx.run_until_parked();
        assert_eq!(top(cx), before);
        file.read_with(cx, |file, _| assert_eq!(file.position(), (2, 5)));

        // A place asked for while the reload waits wins over the old one.
        file.update(cx, |file, cx| {
            file.set_text(text.clone(), cx);
            file.reveal(0..0, cx);
        });
        cx.run_until_parked();
        assert_eq!(top(cx), 0);

        // A file cut short shows its end, not a blank page.
        state.update(cx, |state, cx| {
            state.set_scroll_offset(gpui::point(px(0.), px(-8_000.)), cx)
        });
        cx.run_until_parked();
        file.update(cx, |file, cx| file.set_text("one\ntwo".into(), cx));
        cx.run_until_parked();
        assert_eq!(top(cx), 0);
    }

    #[gpui::test]
    fn file_shortcuts_preserve_multibyte_selections(cx: &mut TestAppContext) {
        let (file, state, cx) = open("🌱 foo\n  foo", cx);
        file.update(cx, |f, cx| f.reveal(5..8, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-d"
        } else {
            "ctrl-d"
        });
        cx.run_until_parked();
        state.read_with(cx, |state, _| assert_eq!(state.selections().len(), 2));
        let toggle = if cfg!(target_os = "macos") {
            "cmd-/"
        } else {
            "ctrl-/"
        };
        cx.simulate_keystrokes(toggle);
        cx.run_until_parked();
        file.read_with(cx, |f, _| assert_eq!(f.text(), "// 🌱 foo\n//   foo"));
        cx.simulate_keystrokes(toggle);
        cx.run_until_parked();
        file.read_with(cx, |f, _| assert_eq!(f.text(), "🌱 foo\n  foo"));
    }

    #[gpui::test]
    fn large_file_reveal_and_delete_keep_cursor_in_bounds(cx: &mut TestAppContext) {
        let text = "// Việt 🌱\n".repeat(10_000);
        let end = text.len();
        let (file, state, cx) = open("", cx);
        file.update(cx, |file, cx| {
            file.set_text(text, cx);
            file.reveal(end..end, cx);
        });
        cx.run_until_parked();
        file.read_with(cx, |file, _| assert_eq!(file.position(), (10_001, 1)));
        state.update(cx, |state, cx| state.set_selected_range(0..end, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("backspace");
        cx.run_until_parked();
        file.read_with(cx, |file, _| {
            assert_eq!(file.text(), "");
            assert_eq!(file.position(), (1, 1));
        });
    }

    #[gpui::test]
    fn multiple_cursors_share_one_document(cx: &mut TestAppContext) {
        let (file, state, cx) = open("a\nb", cx);
        state.update(cx, |state, cx| {
            state.set_selections(vec![(1..1, false), (3..3, false)], cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("x");
        cx.run_until_parked();
        file.read_with(cx, |file, _| assert_eq!(file.text(), "ax\nbx"));
    }

    #[gpui::test]
    fn shortcuts_during_pending_reload_do_not_panic_or_corrupt(cx: &mut TestAppContext) {
        let (file, _, cx) = open("longer line with text\nsecond line", cx);
        file.update(cx, |file, cx| file.reveal(17..21, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            file.update(cx, |file, cx| {
                // Reload shrinks the buffer before the next frame syncs EditorState.
                file.set_text("short".into(), cx);
                file.select_next(&keys::SelectNext, window, cx);
                file.comment(&keys::ToggleComment, window, cx);
                file.fold(true, cx);
                file.fold(false, cx);
            });
        });
        cx.run_until_parked();
        file.read_with(cx, |file, _| {
            assert_eq!(file.text(), "short");
            assert!(!file.reload);
            assert!(file.folds.is_empty());
        });
    }

    /// A block taller than the window, scrolled so its first line is pinned.
    fn pinned(
        cx: &mut TestAppContext,
    ) -> (
        Entity<FileEditor>,
        Entity<EditorState>,
        &mut VisualTestContext,
    ) {
        let (file, state, cx) = open("", cx);
        let text = format!("fn a() {{\n{}}}\n", "    b();\n".repeat(400));
        file.update(cx, |file, cx| file.set_text(text, cx));
        settle(cx);
        state.update(cx, |state, cx| {
            state.set_scroll_offset(gpui::point(px(0.), px(-2_000.)), cx)
        });
        settle(cx);
        (file, state, cx)
    }

    /// Lets the pass for folds and brackets finish.
    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_wheel_scrolls_over_the_pinned_lines(cx: &mut TestAppContext) {
        let (file, state, cx) = pinned(cx);
        let top = state.read_with(cx, |state, _| {
            state.visible_row_range().map_or(0, |rows| rows.start)
        });
        let at = file.read_with(cx, |file, _| {
            assert_eq!(syntax::around(&file.folds, top, 3), [0]);
            file.origin.get() + gpui::point(px(80.), px(8.))
        });
        let before = state.read_with(cx, |state, _| state.scroll_offset().y);
        cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
        cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-200.))),
            modifiers: Default::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        settle(cx);
        let after = state.read_with(cx, |state, _| state.scroll_offset().y);
        assert_eq!(after, before - px(200.));
    }

    #[gpui::test]
    fn a_theme_change_keeps_the_pinned_lines(cx: &mut TestAppContext) {
        let (file, _, cx) = pinned(cx);
        cx.update(|_, cx| crate::theme::Theme::set_mode_now(crate::theme::Mode::Dark, cx));
        // The new colors are drawn, the pass for the brackets still waits.
        cx.run_until_parked();
        file.read_with(cx, |file, cx| {
            assert_eq!(file.colors, cx.theme().colors.syntax);
            assert!(!file.folds.is_empty());
        });
    }
}
