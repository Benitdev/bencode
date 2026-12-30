use gpui::{
    AnyElement, App, Bounds, Div, ElementId, Entity, HoverListenerMode, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Role, Stateful, Styled, Window, canvas, div,
    prelude::*,
};

use super::{
    aim,
    menu::{Open, at_depth, choose},
    model::{Entry, Kind, Menu, MenuItem},
    row::MenuRow,
};
use crate::{
    forms::{Run, surface},
    theme::ActiveTheme,
    typography::KbdCombo,
};

/// `open`: the row's submenu is showing.
fn row(item: &MenuItem, ix: usize, current: bool, open: bool, cx: &App) -> gpui::base::Button {
    MenuRow::new(("row", ix), item.label.clone())
        .icon(item.icon)
        .hits(item.hits.clone())
        .checked(match item.kind {
            Kind::Check(on) => Some(on),
            _ => None,
        })
        .submenu(matches!(item.kind, Kind::Sub(_)).then_some(open))
        .disabled(item.disabled)
        .current(current && !item.disabled)
        .hint(item.keys.as_ref().map(|keys| {
            div()
                .flex_none()
                .pl_4()
                .text_color(cx.theme().colors.fg_subtle)
                .child(KbdCombo::new(keys))
                .into_any_element()
        }))
        .build(cx)
}

pub(super) struct PanelArgs<'a> {
    pub id: &'a ElementId,
    pub menu: &'a Menu,
    pub state: &'a Entity<Open>,
    pub depth: usize,
    pub close: &'a Run,
    pub head: Option<AnyElement>,
}

pub(super) fn panel(args: PanelArgs<'_>, window: &Window, cx: &App) -> Stateful<Div> {
    let PanelArgs {
        id,
        menu,
        state,
        depth,
        close,
        head,
    } = args;
    let open = state.read(cx);
    let here = at_depth(menu, &open.levels, depth).expect("settled levels follow submenu rows");
    let at = open.levels[depth].at;
    let beside = open.levels.len() > depth + 1;
    let theme = cx.theme();
    let colors = &theme.colors;
    let rows = here
        .entries
        .iter()
        .enumerate()
        .map(|(ix, entry)| match entry {
            Entry::Separator => gpui::component::separator::Separator::horizontal()
                .my_1()
                .color(colors.border)
                .into_any_element(),
            Entry::Item(item) => {
                let marked = at == Some(ix);
                let sub = matches!(item.kind, Kind::Sub(_));
                let (hover, click, close, menu) =
                    (state.clone(), state.clone(), close.clone(), menu.clone());
                let hover_menu = menu.clone();
                let label = item.label.clone();
                row(item, ix, marked, marked && beside, cx)
                    .debug_selector(move || format!("menu-row-{label}"))
                    .when(!item.disabled, |row| {
                        let left = state.clone();
                        row.on_mouse_move(move |event, _, cx| {
                            aim::hover(&hover, &hover_menu, (depth, ix), sub, event.position, cx)
                        })
                        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                        .on_hover(move |hovered, _, cx| {
                            if !hovered {
                                aim::leave(&left, (depth, ix), cx);
                            }
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                                choose(&click, &menu, depth, ix, &close, window, cx);
                            },
                        )
                    })
                    .when(marked && sub, |row| {
                        row.child(measure(state.clone(), move |open, bounds| {
                            let level = &mut open.levels[depth];
                            let changed = level.row != bounds;
                            level.row = bounds;
                            changed
                        }))
                    })
                    .into_any_element()
            }
        });
    surface((id.clone(), format!("panel-{depth}")), window, cx)
        .role(Role::Menu)
        .debug_selector(move || format!("menu-panel-{depth}"))
        .relative()
        // Rows under this panel take no hover.
        .occlude()
        // Presses here are the menu's, not its host's.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .min_w(theme.menu_width())
        .p_1()
        .flex()
        .flex_col()
        .children(head)
        .children(rows)
        .child(measure(state.clone(), move |open, bounds| {
            let level = &mut open.levels[depth];
            let changed = level.panel != bounds;
            level.panel = bounds;
            changed
        }))
}

/// Records the host's, a marked row's or a panel's box.
pub(super) fn measure(
    state: Entity<Open>,
    write: impl Fn(&mut Open, Bounds<Pixels>) -> bool + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            if state.update(cx, |open, _| write(open, bounds)) {
                state.update(cx, |_, cx| cx.notify());
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
