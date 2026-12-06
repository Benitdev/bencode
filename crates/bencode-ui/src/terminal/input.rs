use std::ops::Range;

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as Cell, Side},
    selection::{Selection, SelectionType},
    term::TermMode,
};
use gpui::{
    App, Bounds, ClipboardItem, Context, EntityInputHandler, InteractiveElement, KeyBinding,
    KeyDownEvent, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, ScrollEvent, UTF16Selection, Window, actions,
};

use crate::menus::{Menu, MenuItem, PointMenu, run_on};

use super::{
    keys,
    links::{Target, links},
    view::{Terminal, TerminalEvent},
};

actions!(
    ely_terminal,
    [
        SendTab,
        SendBackTab,
        Copy,
        Paste,
        Clear,
        SelectAll,
        PageUp,
        PageDown,
        Find
    ]
);

pub const CONTEXT: &str = "ElyTerminal";

/// Copy, Paste, Clear, Find and Select All: a shell keeps Ctrl's plain
/// letters.
struct Chords {
    copy: &'static str,
    paste: &'static str,
    clear: &'static str,
    find: &'static str,
    select_all: &'static str,
}

fn chords() -> Chords {
    if cfg!(target_os = "macos") {
        Chords {
            copy: "cmd-c",
            paste: "cmd-v",
            clear: "cmd-k",
            find: "cmd-f",
            select_all: "cmd-a",
        }
    } else {
        Chords {
            copy: "ctrl-shift-c",
            paste: "ctrl-shift-v",
            clear: "ctrl-shift-k",
            find: "ctrl-shift-f",
            select_all: "ctrl-shift-a",
        }
    }
}

/// Tab and Shift-Tab go to the program here, ahead of focus moves; the rest are the app's own.
pub(crate) fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    let keys = chords();
    cx.bind_keys([
        KeyBinding::new("tab", SendTab, context),
        KeyBinding::new("shift-tab", SendBackTab, context),
        KeyBinding::new(keys.copy, Copy, context),
        KeyBinding::new(keys.paste, Paste, context),
        KeyBinding::new(keys.clear, Clear, context),
        KeyBinding::new(keys.select_all, SelectAll, context),
        KeyBinding::new("shift-pageup", PageUp, context),
        KeyBinding::new("shift-pagedown", PageDown, context),
        KeyBinding::new(keys.find, Find, context),
    ]);
}

pub(crate) fn listen<E: InteractiveElement>(root: E, cx: &mut Context<Terminal>) -> E {
    root.on_action(cx.listener(|terminal, _: &SendTab, _, cx| terminal.input(b"\t".to_vec(), cx)))
        .on_action(
            cx.listener(|terminal, _: &SendBackTab, _, cx| terminal.input(b"\x1b[Z".to_vec(), cx)),
        )
        .on_action(cx.listener(|terminal, _: &Copy, _, cx| terminal.copy(cx)))
        .on_action(cx.listener(|terminal, _: &Paste, _, cx| terminal.paste(cx)))
        .on_action(cx.listener(|terminal, _: &Clear, _, cx| terminal.clear(cx)))
        .on_action(cx.listener(|terminal, _: &SelectAll, _, cx| terminal.select_all(cx)))
        .on_action(cx.listener(|terminal, _: &PageUp, _, cx| terminal.scroll(Scroll::PageUp, cx)))
        .on_action(
            cx.listener(|terminal, _: &PageDown, _, cx| terminal.scroll(Scroll::PageDown, cx)),
        )
        .on_action(cx.listener(|_, _: &Find, _, cx| cx.emit(TerminalEvent::Find)))
        .on_key_down(cx.listener(Terminal::key_down))
        .on_mouse_down(MouseButton::Left, cx.listener(Terminal::press))
        .on_mouse_down(MouseButton::Right, cx.listener(Terminal::secondary_press))
        .on_mouse_move(cx.listener(Terminal::moved))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|terminal, _, _, _| terminal.selecting = false),
        )
        .on_scroll(cx.listener(Terminal::wheel))
        .on_modifiers_changed(
            cx.listener(|terminal, event: &ModifiersChangedEvent, _, cx| {
                if !event.modifiers.secondary(cx) && terminal.hovered.take().is_some() {
                    cx.notify();
                }
            }),
        )
}

impl Terminal {
    /// Bytes from the keyboard: back to the newest line, no selection.
    pub(crate) fn input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        {
            let mut term = self.term.lock();
            term.scroll_display(Scroll::Bottom);
            term.selection = None;
        }
        self.write(bytes);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        if let Some(bytes) = keys::bytes(&event.keystroke, app_cursor) {
            self.input(bytes, cx);
            cx.stop_propagation();
        }
    }

    /// Copy, Paste and Clear (MonoCode `terminal/context_menu.rs`). What is
    /// selected stays selected, for Copy.
    fn secondary_press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if let Some(open) = self.menu.take() {
            open.close(window, cx);
        }
        let row = |label: &'static str, keys: &'static str, enabled: bool| {
            MenuItem::new(label).keys(keys).disabled(!enabled)
        };
        let keys = chords();
        let selected = self.term.lock().selection_to_string().is_some();
        let clipboard = cx
            .read_from_clipboard()
            .is_some_and(|item| item.text().is_some());
        let menu = Menu::new()
            .item(row("Copy", keys.copy, selected).on_click(run_on(&self.focus, Copy)))
            .item(row("Paste", keys.paste, clipboard).on_click(run_on(&self.focus, Paste)))
            .item(row("Select All", keys.select_all, true).on_click(run_on(&self.focus, SelectAll)))
            .separator()
            .item(row("Clear", keys.clear, true).on_click(run_on(&self.focus, Clear)));
        self.menu = Some(PointMenu::open(menu, event.position, cx));
        cx.stop_propagation();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.term.lock().selection_to_string() {
            log::info!("terminal: copied {} characters", text.chars().count());
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Everything the terminal holds, its scrollback included (MonoCode's
    /// terminal menu Select All), ready for Copy.
    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        {
            let mut term = self.term.lock();
            let (top, bottom, last) = (
                term.topmost_line(),
                term.bottommost_line(),
                term.last_column(),
            );
            let mut selection =
                Selection::new(SelectionType::Simple, Cell::new(top, Column(0)), Side::Left);
            selection.update(Cell::new(bottom, last), Side::Right);
            term.selection = Some(selection);
        }
        cx.notify();
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        self.input(keys::paste(&text, bracketed), cx);
    }

    /// The cell under a window point, and which half of it.
    fn cell_at(&self, position: Point<Pixels>) -> (usize, Cell, Side) {
        let x = ((position.x - self.origin.x) / self.cell.width).max(0.0);
        let y = ((position.y - self.origin.y) / self.cell.height).max(0.0);
        let (columns, lines) = self.size;
        let (column, row) = ((x as usize).min(columns - 1), (y as usize).min(lines - 1));
        let offset = self.term.lock().grid().display_offset() as i32;
        let side = if x.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (
            row,
            Cell::new(Line(row as i32 - offset), Column(column)),
            side,
        )
    }

    /// The link a row shows at `column`: its columns and target.
    pub(crate) fn link_at(
        &self,
        row: usize,
        column: usize,
    ) -> Option<(usize, Range<usize>, Target)> {
        let cells = self.shown.rows.get(row)?.cells();
        let text = cells.concat();
        let column_of = |byte: usize| {
            let mut from = 0;
            cells
                .iter()
                .position(|cell| {
                    let past = from >= byte;
                    from += cell.len();
                    past
                })
                .unwrap_or(cells.len())
        };
        links(&text).into_iter().find_map(|(bytes, target)| {
            let (start, end) = (column_of(bytes.start), column_of(bytes.end));
            (start..end)
                .contains(&column)
                .then_some((row, start..end, target))
        })
    }

    fn press(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (row, cell, side) = self.cell_at(event.position);
        if event.modifiers.secondary(cx)
            && let Some((_, _, target)) = self.link_at(row, cell.column.0)
        {
            log::info!("terminal: open {target:?}");
            match &target {
                Target::Url(url) => cx.open_url(url),
                Target::Path { .. } => cx.emit(TerminalEvent::Open(target)),
            }
            return;
        }
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            count if count >= 3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.term.lock().selection = Some(Selection::new(kind, cell, side));
        self.selecting = true;
        cx.notify();
    }

    fn moved(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (row, cell, side) = self.cell_at(event.position);
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            if let Some(selection) = self.term.lock().selection.as_mut() {
                selection.update(cell, side);
            }
            cx.notify();
            return;
        }
        let hovered = event
            .modifiers
            .secondary(cx)
            .then(|| self.link_at(row, cell.column.0))
            .flatten();
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.rest += event.delta.pixel_delta(self.cell.height).y;
        let lines = (self.rest / self.cell.height).trunc() as i32;
        if lines == 0 {
            return;
        }
        self.rest -= self.cell.height * lines as f32;
        let mode = *self.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) {
            // A program tracking the mouse (vim, htop, tmux) takes the wheel
            // at the pointer's cell rather than the history scrolling.
            let (row, cell, _) = self.cell_at(event.position);
            let notch = keys::wheel(
                lines > 0,
                row,
                cell.column.0,
                mode.contains(TermMode::SGR_MOUSE),
            );
            self.write(notch.repeat(lines.unsigned_abs() as usize));
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let arrow: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            self.write(arrow.repeat(lines.unsigned_abs() as usize));
        } else {
            self.scroll(Scroll::Delta(lines), cx);
        }
    }
}

impl EntityInputHandler for Terminal {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (row, column, _) = self.shown.cursor?;
        let origin = self.origin
            + gpui::point(
                self.cell.width * column as f32,
                self.cell.height * row as f32,
            );
        Some(Bounds::new(origin, self.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};

    use super::Terminal;

    #[gpui::test]
    fn select_all_takes_the_scrollback_too(cx: &mut TestAppContext) {
        let lines: String = (1..=30).map(|n| format!("line {n}\r\n")).collect();
        let terminal = cx.new(|cx| Terminal::replay(lines.as_bytes(), 20, 5, cx));
        terminal.update(cx, |terminal, cx| terminal.select_all(cx));
        let selected =
            terminal.read_with(cx, |terminal, _| terminal.term.lock().selection_to_string());
        let selected = selected.expect("a selection");
        assert!(selected.starts_with("line 1\n"), "{selected:?}");
        assert!(selected.contains("line 30"), "{selected:?}");
    }
}
