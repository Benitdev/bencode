use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    ops::Range,
    rc::Rc,
};

use gpui::{
    AnyElement, Bounds, Context, ElementInputHandler, HighlightStyle, Hsla, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Render,
    ScrollStrategy, SharedString, Styled, StyledText, Window, canvas, div, fill, font, point, size,
    uniform_list,
};

use super::{
    decor::ReadOnlyBanner,
    keys::{CONTEXT, listen},
    layout::{Row, around, hidden, rows},
    state::{CodeEditor, EditorEvent},
    syntax::{self, Bracket, brackets, folds},
};
use crate::theme::{ActiveTheme, TextSize};

pub(crate) type MinimapTokens = Rc<Vec<Vec<(usize, usize, Hsla)>>>;
type LineColorCache = RefCell<HashMap<usize, Vec<(Range<usize>, HighlightStyle)>>>;

const LINE_HIGHLIGHT_CACHE_CAP: usize = 4096;

/// What one render worked out, for the rows the list builds after it.
#[derive(Default)]
pub(crate) struct Frame {
    pub rows: Vec<Row>,
    pub folds: Vec<(usize, usize)>,
    pub brackets: Vec<Bracket>,
    pub advance: Pixels,
    pub line: Pixels,
    pub matched: Option<(usize, usize)>,
    pub occurrences: Vec<Range<usize>>,
    /// The text `occurrences` are of; `None` while nothing is highlighted.
    pub needle: Option<String>,
    /// The buffer stamp these offsets were found in.
    pub stamp: u64,
    pub pad: usize,
    pub folded: BTreeSet<usize>,
    pub active_fold: Option<usize>,
    pub palette: Option<[Hsla; 3]>,
    pub language: SharedString,
    pub line_highlights: LineColorCache,
    pub minimap_tokens: Option<MinimapTokens>,
    /// The minimap's box, from its last paint.
    pub minimap: Bounds<Pixels>,
}

/// Lines of code a row's height holds, as leading.
const LEADING: f32 = 1.6;
/// Blocks the sticky header shows at most.
const STICKY: usize = 3;
/// Columns the minimap spans, in code characters.
const MINIMAP: f32 = 12.0;

impl CodeEditor {
    /// The text the primary selection or its word gives, for highlighting where else it appears.
    fn needle(&self) -> Option<String> {
        let primary = self.primary();
        let range = if primary.is_empty() {
            let word = self.buffer.word_at(primary.head);
            let text = &self.buffer.text()[word.clone()];
            text.chars()
                .all(|ch| ch.is_alphanumeric() || ch == '_')
                .then_some(word)?
        } else {
            primary.range()
        };
        (!range.is_empty()).then(|| self.buffer.text()[range].to_string())
    }

    /// The first line the list shows, after scrolling.
    pub(crate) fn top_line(&self) -> Option<usize> {
        let scrolled = -self.scroll.0.borrow().base_handle.offset().y;
        let first = (scrolled / self.frame.line).floor().max(0.0) as usize;
        self.frame.rows[first.min(self.frame.rows.len().saturating_sub(1))..]
            .iter()
            .find_map(|row| match row {
                Row::Line(line) => Some(*line),
                _ => None,
            })
    }

    pub(super) fn line_colors_cached(
        &self,
        line: usize,
        cx: &gpui::App,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let s = &cx.theme().colors.syntax;
        let palette = [s.keyword, s.string, s.comment];
        let cacheable = self.options.highlighter.is_none()
            && self.frame.stamp == self.buffer.stamp()
            && self.frame.palette == Some(palette)
            && self.frame.language == self.options.language;
        if cacheable && let Some(hit) = self.frame.line_highlights.borrow().get(&line) {
            return hit.clone();
        }
        let computed = self.line_colors(self.row_text(line), cx);
        if cacheable {
            let mut cache = self.frame.line_highlights.borrow_mut();
            if cache.len() >= LINE_HIGHLIGHT_CACHE_CAP {
                cache.clear();
            }
            cache.insert(line, computed.clone());
        }
        computed
    }

    fn sticky(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (hover, variable, surface, border) = {
            let colors = &cx.theme().colors;
            (
                colors.hover,
                colors.syntax.variable,
                colors.surface,
                colors.border,
            )
        };
        let top = self.top_line()?;
        let headers = around(&self.frame.folds, top, STICKY);
        if headers.is_empty() {
            return None;
        }
        let rows = headers.into_iter().map(|line| {
            let text = self.buffer.line(line).to_string();
            let styles = self.line_colors(&text, cx);
            let jump = cx.entity();
            div()
                .id(("sticky", line))
                .h(self.frame.line)
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.prevent_default();
                    jump.update(cx, |editor, cx| {
                        if line >= editor.buffer.lines() {
                            return;
                        }
                        let at = editor.buffer.line_range(line).start + editor.buffer.indent(line);
                        let cursor = at..at;
                        editor.select([cursor], cx);
                        editor.reveal(false, cx);
                    });
                })
                .child(
                    div()
                        .flex_none()
                        .w(self.frame.advance * (self.gutter_columns() + 1) as f32),
                )
                .child(
                    div().flex_1().min_w_0().overflow_hidden().child(
                        div()
                            .ml(-self.pan.x)
                            .line_height(self.frame.line)
                            .whitespace_nowrap()
                            .text_color(variable)
                            .child(StyledText::new(text).with_highlights(styles)),
                    ),
                )
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bg(surface)
                .border_b_1()
                .border_color(border)
                .children(rows)
                .into_any_element(),
        )
    }

    fn minimap_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let (border, shade) = {
            let colors = &cx.theme().colors;
            (colors.border, colors.hover)
        };
        let (advance, line) = (self.frame.advance, self.frame.line);
        let tokens: MinimapTokens = if let Some(cached) = &self.frame.minimap_tokens {
            Rc::clone(cached)
        } else {
            Rc::new(
                self.frame
                    .rows
                    .iter()
                    .map(|row| match row {
                        Row::Line(at) => {
                            let text = self.buffer.line(*at);
                            self.line_colors_cached(*at, cx)
                                .into_iter()
                                .filter_map(|(range, style)| {
                                    let start = text[..range.start].chars().count();
                                    let len = text[range].chars().count();
                                    style.color.map(|color| (start, len, color))
                                })
                                .collect()
                        }
                        _ => Vec::new(),
                    })
                    .collect(),
            )
        };
        let scroll = self.scroll.clone();
        let entity = cx.entity();
        let (drag, press) = (cx.entity(), cx.entity());
        div()
            .id("minimap")
            .relative()
            .flex_none()
            .w(advance * MINIMAP)
            .h_full()
            .border_l_1()
            .border_color(border)
            .cursor_pointer()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        entity.update(cx, |editor, _| editor.frame.minimap = bounds);
                    },
                    move |bounds, _, window, _| {
                        let rows = tokens.len().max(1) as f32;
                        let tall = (line * 0.15).min(bounds.size.height / rows);
                        let wide = advance * 0.12;
                        let state = scroll.0.borrow();
                        let viewport = state.base_handle.bounds().size.height;
                        let scrolled = -state.base_handle.offset().y;
                        let top = bounds.origin.y + scrolled / line * tall;
                        let extent = size(bounds.size.width, viewport / line * tall);
                        window.paint_quad(fill(
                            Bounds::new(point(bounds.origin.x, top), extent),
                            shade,
                        ));
                        for (ix, spans) in tokens.iter().enumerate() {
                            for (start, len, color) in spans {
                                let origin = point(
                                    bounds.origin.x + wide * (*start + 2) as f32,
                                    bounds.origin.y + tall * ix as f32,
                                );
                                let extent = size(wide * *len as f32, tall * 0.7);
                                window.paint_quad(fill(
                                    Bounds::new(origin, extent),
                                    color.opacity(0.7),
                                ));
                            }
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                press.update(cx, |editor, cx| editor.jump(event.position.y, cx));
            })
            .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
                if event.dragging() {
                    drag.update(cx, |editor, cx| editor.jump(event.position.y, cx));
                }
            })
            .into_any_element()
    }

    /// Scrolls so the row under a minimap point sits in the middle of the view.
    fn jump(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let bounds = self.frame.minimap;
        let rows = self.frame.rows.len().max(1) as f32;
        let tall = (self.frame.line * 0.15).min(bounds.size.height / rows);
        let row = ((y - bounds.origin.y) / tall).max(0.0);
        let state = self.scroll.0.borrow();
        let viewport = state.base_handle.bounds().size.height;
        let top = (self.frame.line * row - viewport / 2.0).max(Pixels::ZERO);
        state.base_handle.set_offset(point(Pixels::ZERO, -top));
        drop(state);
        cx.notify();
    }
}

impl Render for CodeEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (surface, fg, palette, mono_family, size) = {
            let theme = cx.theme();
            let colors = &theme.colors;
            let palette = [
                colors.syntax.keyword,
                colors.syntax.string,
                colors.syntax.comment,
            ];
            (
                colors.surface,
                colors.fg,
                palette,
                theme.mono_family.clone(),
                theme.text_size(TextSize::Sm) * self.options.scale,
            )
        };
        let pixels = size.to_pixels(window.rem_size());
        let mono = window
            .text_system()
            .resolve_font(&font(mono_family.clone()));
        let advance = match window.text_system().advance(mono, pixels, 'm') {
            Ok(advance) => advance.width,
            Err(error) => {
                log::error!(
                    "code editor: no advance for the code font: {error:#}; columns guessed"
                );
                pixels * 0.6
            }
        };
        let line = (pixels * LEADING).round();
        // Folds, brackets and occurrences scan the whole text: a render with
        // the same text (a blink, a caret move, a scroll) keeps the last ones.
        let stamp = self.buffer.stamp();
        let same_text = self.frame.stamp == stamp;
        let (found, found_brackets) = match same_text {
            true => (
                std::mem::take(&mut self.frame.folds),
                std::mem::take(&mut self.frame.brackets),
            ),
            false => (folds(&self.buffer), brackets(&self.buffer)),
        };
        let matched = syntax::matched(&found_brackets, self.primary().head);
        let needle = self.needle().filter(|_| self.focus.is_focused(window));
        let occurrences = match &needle {
            Some(text) if same_text && self.frame.needle.as_ref() == Some(text) => {
                std::mem::take(&mut self.frame.occurrences)
            }
            Some(text) => syntax::occurrences(&self.buffer, text, 0..self.buffer.lines()),
            None => Vec::new(),
        };
        let minimap = self.frame.minimap;
        // Half a view of room rows: the ends center too.
        self.pad = match self.options.typewriter && line > Pixels::ZERO {
            true => (self.metrics.height / 2.0 / line).ceil() as usize,
            false => 0,
        };
        let same_rows = same_text && self.frame.pad == self.pad && self.frame.folded == self.folded;
        let shown = if same_rows {
            std::mem::take(&mut self.frame.rows)
        } else {
            let hide = hidden(self.buffer.lines(), &found, &self.folded);
            let mut shown = vec![Row::Room; self.pad];
            shown.extend(rows(&self.buffer, &hide));
            shown.extend(std::iter::repeat_n(Row::Room, self.pad));
            shown
        };
        let caret_line = self.buffer.line_of(self.primary().head);
        let active_fold = found
            .iter()
            .filter(|(header, end)| *header < caret_line && caret_line <= *end)
            .map(|(header, _)| self.buffer.indent(*header))
            .next_back();
        let style_same = same_text
            && self.frame.palette == Some(palette)
            && self.frame.language == self.options.language
            && self.options.highlighter.is_none();
        let line_highlights = if style_same {
            std::mem::take(&mut self.frame.line_highlights)
        } else {
            RefCell::default()
        };
        let minimap_tokens = if same_rows && style_same {
            self.frame.minimap_tokens.take()
        } else {
            None
        };
        self.frame = Frame {
            rows: shown,
            folds: found,
            brackets: found_brackets,
            advance,
            line,
            matched,
            occurrences,
            needle,
            stamp,
            pad: self.pad,
            folded: self.folded.clone(),
            active_fold,
            palette: Some(palette),
            language: self.options.language.clone(),
            line_highlights,
            minimap_tokens,
            minimap,
        };
        if self.options.minimap && self.frame.minimap_tokens.is_none() {
            let built: Vec<Vec<(usize, usize, Hsla)>> = self
                .frame
                .rows
                .iter()
                .map(|row| match row {
                    Row::Line(at) => {
                        let text = self.buffer.line(*at);
                        self.line_colors_cached(*at, cx)
                            .into_iter()
                            .filter_map(|(range, style)| {
                                let start = text[..range.start].chars().count();
                                let len = text[range].chars().count();
                                style.color.map(|color| (start, len, color))
                            })
                            .collect()
                    }
                    _ => Vec::new(),
                })
                .collect();
            self.frame.minimap_tokens = Some(Rc::new(built));
        }
        self.metrics.advance = advance;
        self.metrics.line = line;
        self.metrics.size = pixels;
        self.settle_pan(window, cx);
        // Typewriter: the caret's row centers as it moves.
        let centered = (self.primary_row(), self.metrics.height, line);
        if self.options.typewriter && self.centered != Some(centered) {
            self.scroll
                .scroll_to_item_strict(centered.0, ScrollStrategy::Center);
            self.centered = Some(centered);
        }
        let sticky = if self.options.sticky {
            self.sticky(cx)
        } else {
            None
        };
        let count = self.frame.rows.len();
        let list = uniform_list(
            "editor-rows",
            count,
            cx.processor(|editor, range: Range<usize>, window, cx| {
                range.map(|ix| editor.row(ix, window, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let (top, focus, input) = (cx.entity(), self.focus.clone(), cx.entity());
        let unlock = cx.entity();
        let banner = self.options.read_only.then(|| {
            ReadOnlyBanner::new(
                ("read-only", cx.entity_id().as_u64()),
                "This file is read-only.",
            )
            .action("Make editable", move |_, cx| {
                unlock.update(cx, |editor, cx| {
                    editor.set_read_only(false, cx);
                    cx.emit(EditorEvent::Unlock);
                })
            })
        });
        let gutter_width = advance * self.gutter_columns() as f32;
        let body = div()
            .relative()
            .flex_1()
            .h_full()
            .min_h_0()
            .child(list)
            .children(sticky)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let resized = top.update(cx, |editor, _| {
                            editor.metrics.top = bounds.origin.y;
                            editor.metrics.left =
                                bounds.origin.x + gutter_width + advance - editor.pan.x;
                            editor.pan.width = (bounds.size.width - gutter_width).max(Pixels::ZERO);
                            let resized = editor.metrics.height != bounds.size.height;
                            editor.metrics.height = bounds.size.height;
                            resized
                        });
                        // A new height centers the caret again.
                        if resized {
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        if self.menu.as_ref().is_some_and(|menu| !menu.is_open(cx)) {
            self.menu = None;
        }
        let menu = self.menu.as_ref().and_then(|menu| menu.element(window, cx));
        let root = div()
            .id(("code-editor", cx.entity_id().as_u64()))
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .rounded(gpui::px(6.0))
            .overflow_hidden()
            .bg(surface)
            .font_family(mono_family)
            .text_size(size)
            .text_color(fg)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|editor, _, _, _| editor.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|editor, _, _, _| editor.dragging = false),
            )
            .children(banner)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(body)
                    .children(self.options.minimap.then(|| self.minimap_view(cx))),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, input.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        crate::menus::beside(listen(root, cx), menu)
    }
}
