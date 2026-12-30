//! One row of a menu, drawn the same way by the menus here and by the app's
//! own (`src/ui/explorer_menu.rs`), whose rows change while they are open.

use std::ops::Range;

use gpui::{
    AnyElement, App, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, accesskit::Toggled, div, prelude::*,
    relative, rgb,
};

use crate::{
    navigation::marked,
    primitives::{Icon, IconName},
    theme::{
        ActiveTheme, ControlSize, Fill, IconSize, Ink, InteractiveSurface as _, Radius, TextSize,
        Tone as _,
    },
};

/// A destructive row's ink and fill: MonoCode `text-red-300`, `bg-red-500`.
const DANGER_INK: u32 = 0xfca5a5;
const DANGER_FILL: u32 = 0xef4444;

/// Where the menu stands, which sets its rows' spacing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowLook {
    /// Under a button: a slot ahead of every label holds its icon or check.
    #[default]
    Dropdown,
    /// A context menu: labels start at the edge, a check closes the row.
    Context,
}

/// A menu's row. [`MenuRow::build`] gives Kit's button, on which the menu
/// puts its own pointer handlers; the menu keeps the keyboard focus.
pub struct MenuRow {
    id: ElementId,
    label: SharedString,
    look: RowLook,
    icon: Option<IconName>,
    /// Drawn in place of `icon`, such as a spinner.
    lead: Option<AnyElement>,
    hits: Vec<Range<usize>>,
    description: Option<SharedString>,
    hint: Option<AnyElement>,
    checked: Option<bool>,
    submenu: Option<bool>,
    disabled: bool,
    danger: bool,
    current: bool,
}

impl MenuRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            look: RowLook::default(),
            icon: None,
            lead: None,
            hits: Vec::new(),
            description: None,
            hint: None,
            checked: None,
            submenu: None,
            disabled: false,
            danger: false,
            current: false,
        }
    }

    pub fn look(mut self, look: RowLook) -> Self {
        self.look = look;
        self
    }

    pub fn icon(mut self, icon: Option<IconName>) -> Self {
        self.icon = icon;
        self
    }

    /// `lead` in the icon's place.
    pub fn lead(mut self, lead: Option<AnyElement>) -> Self {
        self.lead = lead;
        self
    }

    /// The label's matched ranges.
    pub(super) fn hits(mut self, hits: Vec<Range<usize>>) -> Self {
        self.hits = hits;
        self
    }

    /// A second line under the label.
    pub fn description(mut self, text: Option<SharedString>) -> Self {
        self.description = text;
        self
    }

    /// At the row's end: its shortcut, or a short note.
    pub fn hint(mut self, hint: Option<AnyElement>) -> Self {
        self.hint = hint;
        self
    }

    /// `Some` for a row that is on or off.
    pub fn checked(mut self, checked: Option<bool>) -> Self {
        self.checked = checked;
        self
    }

    /// `Some` for a row that opens a menu beside it: whether it is open.
    pub fn submenu(mut self, open: Option<bool>) -> Self {
        self.submenu = open;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// The row the keys act on.
    pub fn current(mut self, current: bool) -> Self {
        self.current = current;
        self
    }

    pub fn build(self, cx: &App) -> gpui::base::Button {
        let theme = cx.theme();
        let colors = &theme.colors;
        let context = self.look == RowLook::Context;
        let faint = if context {
            colors.fg.ink(Ink::Faint)
        } else {
            colors.fg_disabled
        };
        let fg = if self.disabled { faint } else { colors.fg };
        let on = self.checked == Some(true);
        let icon = |name, color: Hsla| {
            Icon::new(name)
                .size(IconSize::Sm)
                .color(color)
                .into_any_element()
        };
        let lead = match (self.lead, self.icon) {
            _ if on && !context => Some(icon(IconName::Check, fg)),
            (Some(lead), _) => Some(lead),
            (None, Some(name)) if context || self.disabled => Some(icon(name, fg)),
            (None, Some(name)) => Some(icon(name, colors.fg_muted)),
            (None, None) => None,
        };
        let label = if self.hits.is_empty() {
            self.label.clone().into_any_element()
        } else {
            marked(self.label.clone(), self.hits, cx)
        };
        let role = match self.checked {
            Some(_) => Role::MenuItemCheckBox,
            None => Role::MenuItem,
        };
        gpui::base::Button::new(self.id)
            .focusable(false)
            .role(role)
            .accessibility_label(self.label)
            .disabled(self.disabled)
            .when_some(self.checked, |row, on| {
                row.aria_toggled(if on { Toggled::True } else { Toggled::False })
            })
            .when_some(self.description.clone(), |row, text| {
                row.aria_description(text)
            })
            .when_some(self.submenu, |row, open| row.aria_expanded(open))
            // The menu holds the focus: assistive technology reads this row.
            .when(self.current, |row| row.aria_active_descendant())
            .relative()
            .flex()
            .flex_none()
            .w_full()
            .items_center()
            .px_2()
            .text_color(fg)
            .map(|row| {
                if context {
                    row.gap_3()
                        .rounded(theme.radius(Radius::Lg))
                        .text_size(theme.text_size(TextSize::Base))
                } else {
                    row.gap_2().rounded(theme.radius(Radius::Md))
                }
            })
            .map(|row| {
                if self.description.is_some() {
                    row.py_1p5()
                } else {
                    row.h(theme.control_height(ControlSize::Md))
                }
            })
            .when(!self.disabled, |row| {
                let row = row.cursor_pointer();
                if self.danger {
                    let (ink, fill): (Hsla, Hsla) =
                        (rgb(DANGER_INK).into(), rgb(DANGER_FILL).into());
                    if self.current {
                        row.text_color(ink).bg(fill.opacity(0.2))
                    } else {
                        row.text_color(ink.opacity(0.9))
                            .hover(move |s| s.bg(fill.opacity(0.15)))
                    }
                } else if context {
                    row.ghost_surface(self.current, colors.fg)
                } else {
                    row.when(self.current, |row| row.bg(colors.fg.fill(Fill::Selected)))
                }
            })
            .map(|row| {
                if context {
                    row.children(lead)
                } else {
                    row.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(theme.icon_size(IconSize::Sm))
                            .children(lead),
                    )
                }
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(label))
                    .children(self.description.map(|text| {
                        div()
                            .mt_1()
                            .text_size(theme.text_size(TextSize::Xs))
                            .line_height(relative(1.375))
                            .text_color(colors.fg.ink(Ink::Secondary))
                            .child(text)
                    })),
            )
            .when(on && context, |row| {
                row.child(icon(IconName::Check, colors.fg))
            })
            .when(self.submenu.is_some(), |row| {
                let (size, color) = if context {
                    (IconSize::Sm, colors.fg.ink(Ink::Secondary))
                } else {
                    (IconSize::Xs, colors.fg_subtle)
                };
                row.child(Icon::new(IconName::ChevronRight).size(size).color(color))
            })
            .children(self.hint)
    }
}
