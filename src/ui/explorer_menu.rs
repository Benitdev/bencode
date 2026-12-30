//! MonoCode `ExplorerMenu`: the context menu used across the app, drawn at
//! the pointer. Rows can carry a description, a shortcut, and a danger tint;
//! ↑/↓ move over the rows (wrapping), Enter or Space picks, Esc closes, and
//! a mouse-down anywhere else dismisses it.

use std::rc::Rc;

use bencode_ui::menus::{MenuRow, RowLook};
use bencode_ui::primitives::{IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{
    AnimationExt, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Pixels,
    Point, Role, SharedString, Styled, Window, anchored, deferred, div, prelude::*,
};

use crate::app::BenCodeApp;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

#[derive(Clone, Debug, PartialEq)]
pub struct MenuAction {
    pub id: &'static str,
    pub label: String,
    pub description: Option<String>,
    pub shortcut: Option<SharedString>,
    pub disabled: bool,
    pub danger: bool,
    /// MonoCode `checked`: a check at the row's end.
    pub checked: bool,
    /// What the row acts on when its `id` is shared (e.g. a folder id).
    pub value: Option<String>,
    /// A leading `size-3.5` icon, spinning while `spin` is set.
    pub icon: Option<IconName>,
    pub spin: bool,
    /// MonoCode `title`: shown on hover, so the row keeps its `h-7`.
    pub tooltip: Option<String>,
    /// Opens a submenu beside it (`ChevronRight size-3.5` at its end), and
    /// whether that is open.
    pub submenu: Option<bool>,
}

impl MenuAction {
    pub fn new(id: &'static str, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            description: None,
            shortcut: None,
            disabled: false,
            danger: false,
            checked: false,
            value: None,
            icon: None,
            spin: false,
            tooltip: None,
            submenu: None,
        }
    }

    pub fn submenu(mut self, open: bool) -> Self {
        self.submenu = Some(open);
        self
    }

    pub fn icon(mut self, icon: IconName, spin: bool) -> Self {
        self.icon = Some(icon);
        self.spin = spin;
        self
    }

    pub fn tooltip(mut self, text: Option<String>) -> Self {
        self.tooltip = text;
        self
    }

    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    pub fn description(mut self, text: Option<String>) -> Self {
        self.description = text;
        self
    }

    pub fn shortcut(mut self, keys: impl Into<SharedString>) -> Self {
        self.shortcut = Some(keys.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuEntry {
    Item(MenuAction),
    Separator,
}

/// The rows a key can land on, in order.
fn item_indices(entries: &[MenuEntry]) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, MenuEntry::Item(_)))
        .map(|(ix, _)| ix)
        .collect()
}

/// Moves the active row by `dir`, wrapping across separators; from `None`,
/// `↓` lands on the first row and `↑` on the last.
fn step(entries: &[MenuEntry], active: Option<usize>, dir: isize) -> Option<usize> {
    let rows = item_indices(entries);
    if rows.is_empty() {
        return None;
    }
    match active.and_then(|cur| rows.iter().position(|ix| *ix == cur)) {
        Some(from) => Some(rows[(from as isize + dir).rem_euclid(rows.len() as isize) as usize]),
        None => {
            if dir >= 0 {
                rows.first().copied()
            } else {
                rows.last().copied()
            }
        }
    }
}

/// What a key does to an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    /// This row is the keys' target now.
    Mark(Option<usize>),
    /// The target row was chosen; `None` when there is none yet.
    Pick(Option<usize>),
    Close,
}

/// Reads `key` for a menu whose target row is `active` (MonoCode
/// `ExplorerMenu.onMenuKey`); `None` for a key that is not the menu's.
pub fn read_key(key: &str, entries: &[MenuEntry], active: Option<usize>) -> Option<MenuKey> {
    Some(match key {
        "down" => MenuKey::Mark(step(entries, active, 1)),
        "up" => MenuKey::Mark(step(entries, active, -1)),
        "enter" | "space" => MenuKey::Pick(active),
        "escape" => MenuKey::Close,
        _ => return None,
    })
}

/// The picked row's id, unless it is disabled.
pub fn pick(entries: &[MenuEntry], active: usize) -> Option<&'static str> {
    match entries.get(active) {
        Some(MenuEntry::Item(item)) if !item.disabled => Some(item.id),
        _ => None,
    }
}

/// The picked row itself, unless it is disabled.
pub fn pick_action(entries: &[MenuEntry], active: usize) -> Option<&MenuAction> {
    match entries.get(active) {
        Some(MenuEntry::Item(item)) if !item.disabled => Some(item),
        _ => None,
    }
}

/// Where the menu opens.
#[derive(Clone, Copy, Debug)]
pub enum MenuPlace {
    /// At a window point, as a context menu does.
    At(Point<Pixels>),
    /// Above the element it is placed in (MonoCode `Popover side="top"`).
    Above,
    /// Under the element it is placed in (`Popover side="bottom"`).
    Below,
    /// Top-right corner at a window point, growing left with its rows;
    /// `width` is then a floor (MonoCode `absolute top-full right-0 min-w-*`).
    UnderRight(Point<Pixels>),
}

pub struct MenuView<'a> {
    pub id: &'static str,
    pub entries: &'a [MenuEntry],
    pub active: Option<usize>,
    pub place: MenuPlace,
    pub width: f32,
    pub focus: &'a gpui::FocusHandle,
    /// Drawn above the rows (MonoCode's folder colour swatches).
    pub header: Option<AnyElement>,
    /// [`MENU_LAYER`], or a higher one over something drawn above menus
    /// (the image preview).
    pub layer: usize,
}

/// The layer menus draw on, over the window's content.
pub const MENU_LAYER: usize = 3;

/// What a menu whose state the app holds does to it.
#[derive(Clone, Copy)]
pub struct MenuActions {
    /// The pointer moved over a row: the keys' target is let go.
    pub unmark: fn(&mut BenCodeApp, &mut Context<BenCodeApp>),
    pub pick: fn(&mut BenCodeApp, usize, &mut Context<BenCodeApp>),
    /// A press outside the menu.
    pub dismiss: fn(&mut BenCodeApp, &mut Window, &mut Context<BenCodeApp>),
}

/// [`render_menu`] for a menu whose state the app holds.
pub fn render_app_menu(
    view: MenuView<'_>,
    actions: MenuActions,
    cx: &Context<BenCodeApp>,
) -> AnyElement {
    let id = view.id;
    let gone = move |err| log::debug!("{id}: an event after the app closed: {err:#}");
    let app = cx.entity().downgrade();
    let (hover_app, pick_app) = (app.clone(), app.clone());
    let on_hover = view.active.is_some().then(|| {
        Rc::new(move |_, _: &mut Window, cx: &mut App| {
            hover_app.update(cx, actions.unmark).unwrap_or_else(gone);
        }) as OnHover
    });
    render_menu(
        view,
        on_hover,
        move |ix, _, cx| {
            pick_app
                .update(cx, |this, cx| (actions.pick)(this, ix, cx))
                .unwrap_or_else(gone);
        },
        move |window, cx| {
            app.update(cx, |this, cx| (actions.dismiss)(this, window, cx))
                .unwrap_or_else(gone);
        },
        cx,
    )
}

type OnHover = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Draws the menu in MonoCode's `ExplorerMenu` look, in a glass popover.
/// The active row is the keyboard target. A menu with a flyout can also
/// react to the pointer entering a row.
pub fn render_menu(
    view: MenuView<'_>,
    on_hover: Option<OnHover>,
    on_pick: impl Fn(usize, &mut gpui::Window, &mut App) + 'static,
    on_dismiss: impl Fn(&mut gpui::Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let MenuView {
        id,
        entries,
        active,
        place,
        width,
        focus,
        header,
        layer,
    } = view;
    let theme = cx.theme();
    let colors = &theme.colors;
    let on_pick = Rc::new(on_pick);
    let separator = || {
        // `my-1 h-px bg-content/10`
        div().my_1().h(px(1.0)).bg(colors.fg.fill(Fill::Strong))
    };
    let rows = entries.iter().enumerate().map(|(ix, entry)| {
        let MenuEntry::Item(item) = entry else {
            return separator().into_any_element();
        };
        let (hover, pick) = (on_hover.clone(), on_pick.clone());
        MenuRow::new(
            SharedString::from(format!("{id}-row-{ix}")),
            item.label.clone(),
        )
        .look(RowLook::Context)
        .icon(item.icon.filter(|_| !item.spin))
        .lead(item.icon.filter(|_| item.spin).map(|icon| {
            let ink = if item.disabled {
                colors.fg.ink(Ink::Faint)
            } else {
                colors.fg
            };
            crate::ui::spinner::spinning_icon(icon, IconSize::Sm, ink, cx)
        }))
        .description(item.description.clone().map(SharedString::from))
        // `Check size-3.5`: an unchecked row is a plain one.
        .checked(item.checked.then_some(true))
        .submenu(item.submenu)
        .disabled(item.disabled)
        .danger(item.danger)
        .current(active == Some(ix))
        .hint(item.shortcut.clone().filter(|_| !item.checked).map(|keys| {
            // `shrink-0 text-[11px] text-content/40`
            div()
                .flex_none()
                .text_size(Text::Sm.px())
                .text_color(colors.fg.ink(Ink::Muted))
                .child(keys)
                .into_any_element()
        }))
        .build(cx)
        .when_some(hover, |el, hover| {
            el.on_hover(move |hovered, window, cx| {
                if *hovered {
                    hover(ix, window, cx);
                }
            })
        })
        .when(!item.disabled, |el| {
            el.on_click(move |_, window, cx| pick(ix, window, cx))
        })
        .when_some(item.tooltip.clone(), |el, tip| {
            el.tooltip(Tooltip::text(tip))
        })
        .into_any_element()
    });
    let above = matches!(place, MenuPlace::Above);
    let menu = div()
        .id(id)
        .role(Role::Menu)
        .track_focus(focus)
        // Drawn over other rows: a press or hover here must not reach them.
        .occlude()
        .map(|el| match place {
            MenuPlace::UnderRight(_) => el.min_w(px(width)),
            _ => el.w(px(width)),
        })
        .flex()
        .flex_col()
        .overflow_hidden()
        .border_1()
        .border_color(colors.fg.fill(Fill::Strong))
        .on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
        // MonoCode `Popover` glass, under everything the menu holds.
        .child(crate::ui::frost::frost(
            crate::ui::frost::POPOVER_RADIUS,
            cx,
        ))
        // The header brings its own `my-1 h-px` separator.
        .children(header)
        .children(rows);
    // MonoCode `Popover` FRAME: `rounded-xl border border-content/10
    // shadow-xl` over a `backdrop-blur-xl` glass tinted `content/2%`
    // (dark) or `background-base` (light), added above; `p-1` content.
    let menu = menu
        .p_1()
        .rounded(px(12.0))
        .shadow_xl()
        // `popover-open`: 170ms `cubic-bezier(0.16, 1, 0.3, 1)` from
        // opacity 0, `scale(0.94)` and 8px towards the anchor
        // (`--popover-lift: -8px` below a point, `8px` above a trigger).
        // GPUI divs cannot scale, so only the fade and the slide are kept.
        .with_animation(
            SharedString::from(format!("{id}-open")),
            gpui::Animation::new(std::time::Duration::from_millis(170))
                .with_easing(gpui::ease_out_quint()),
            move |el, delta| {
                let lift = 8.0 * (1.0 - delta);
                let el = el.opacity(delta);
                el.mt(px(if above { lift } else { -lift }))
            },
        );
    let anchored = match place {
        MenuPlace::At(position) => anchored().position(position),
        MenuPlace::UnderRight(position) => {
            anchored().anchor(gpui::Anchor::TopRight).position(position)
        }
        MenuPlace::Above => anchored()
            .anchor(gpui::Anchor::BottomLeft)
            .offset(gpui::point(px(0.0), px(-4.0))),
        MenuPlace::Below => anchored()
            .anchor(gpui::Anchor::TopLeft)
            .offset(gpui::point(px(0.0), px(4.0))),
    };
    deferred(anchored.snap_to_window().child(menu))
        .with_priority(layer)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<MenuEntry> {
        vec![
            MenuEntry::Item(MenuAction::new("close", "Close Tab")),
            MenuEntry::Separator,
            MenuEntry::Item(MenuAction::new("others", "Close Other Tabs").disabled(true)),
            MenuEntry::Item(MenuAction::new("delete", "Delete").danger()),
        ]
    }

    #[test]
    fn arrows_skip_separators_and_wrap() {
        let e = entries();
        assert_eq!(step(&e, None, 1), Some(0));
        assert_eq!(step(&e, None, -1), Some(3));
        assert_eq!(step(&e, Some(0), 1), Some(2));
        assert_eq!(step(&e, Some(3), 1), Some(0));
        assert_eq!(step(&e, Some(0), -1), Some(3));
        assert_eq!(step(&[], None, 1), None);
        assert_eq!(step(&[MenuEntry::Separator], None, -1), None);
    }

    #[test]
    fn keys_mark_pick_and_close() {
        let e = entries();
        assert_eq!(read_key("down", &e, None), Some(MenuKey::Mark(Some(0))));
        assert_eq!(read_key("up", &e, Some(0)), Some(MenuKey::Mark(Some(3))));
        assert_eq!(read_key("enter", &e, Some(3)), Some(MenuKey::Pick(Some(3))));
        assert_eq!(read_key("space", &e, None), Some(MenuKey::Pick(None)));
        assert_eq!(read_key("escape", &e, None), Some(MenuKey::Close));
        assert_eq!(read_key("x", &e, None), None);
    }

    #[test]
    fn disabled_rows_and_separators_do_not_pick() {
        let e = entries();
        assert_eq!(pick(&e, 0), Some("close"));
        assert_eq!(pick(&e, 1), None);
        assert_eq!(pick(&e, 2), None);
        assert_eq!(pick(&e, 3), Some("delete"));
    }
}
