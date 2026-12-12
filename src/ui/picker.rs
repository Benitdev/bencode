//! Keyboard pickers share a search field, selection cue and shortcut strip.

use bencode_ui::forms::TextInput;
use bencode_ui::theme::{ActiveTheme, IconSize};
use bencode_ui::typography::Kbd;
use gpui::{App, Div, Entity, IntoElement, ParentElement, Stateful, Styled, div, prelude::*};

use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, SearchField, Text, Tone as _};

pub(super) fn field(id: &'static str, input: &Entity<TextInput>, cx: &App) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .h(px(54.0))
        .px_2p5()
        .border_b_1()
        .border_color(cx.theme().colors.border)
        .child(
            SearchField::new(id, input)
                .height(36.0)
                .radius(8.0)
                .text(Text::Lg, IconSize::Sm),
        )
        .child(Kbd::new("escape"))
}

/// Keep the keyboard target distinct from whichever row is under the pointer.
/// The inset mark takes no space, so changing selection never shifts the title.
pub(super) fn selection(row: Stateful<Div>, active: bool, cx: &App) -> Stateful<Div> {
    let colors = &cx.theme().colors;
    if !active {
        return row.hover(|s| s.bg(colors.fg.fill(Fill::Hover)));
    }
    row.relative().bg(colors.accent.fill(Fill::Bold)).child(
        div()
            .absolute()
            .left(px(3.0))
            .top(gpui::relative(0.25))
            .h(gpui::relative(0.5))
            .w(px(3.0))
            .rounded_full()
            .bg(colors.accent),
    )
}

pub(super) fn footer(cx: &App) -> Div {
    let colors = &cx.theme().colors;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_4()
        .h(px(38.0))
        .px_3()
        .border_t_1()
        .border_color(colors.border)
        .bg(colors.fg.fill(Fill::Faint))
        .text_size(Text::Sm.px())
        .text_color(colors.fg.ink(Ink::Secondary))
}

pub(super) fn hint(keys: &[&str], label: &'static str) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .children(keys.iter().map(|k| Kbd::new(k)))
        .child(label)
}
