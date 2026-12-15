//! The frame MonoCode's composer pickers share (`McpServerPicker`,
//! `SessionFolderPicker`): a box the width of the composer, just above it,
//! with a search row (icon, field, close button), a scrolling list and an
//! optional footer. A click outside closes it.

use bencode_ui::forms::TextInput;
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{
    AnyElement, Context, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    SharedString, Styled, div, prelude::*,
};
use std::{cell::RefCell, rc::Rc};

use crate::app::BenCodeApp;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

type Action = fn(&mut BenCodeApp, &mut Context<BenCodeApp>);

/// Keep Kit's row metrics between frames. A different count or UI scale
/// invalidates the metrics, while filtering keeps the original scroll handle.
#[derive(Default)]
pub(super) struct PickerList {
    handle: std::cell::OnceCell<gpui::component::VirtualListScrollHandle>,
    sizes: RefCell<Rc<Vec<gpui::Size<Pixels>>>>,
}

impl PickerList {
    fn handle(&self) -> &gpui::component::VirtualListScrollHandle {
        self.handle
            .get_or_init(gpui::component::VirtualListScrollHandle::new)
    }

    pub fn reveal(&self, ix: usize) {
        self.handle()
            .scroll_to_item(ix, gpui::ScrollStrategy::Nearest);
    }

    fn metrics(&self, count: usize, height: Pixels) -> Rc<Vec<gpui::Size<Pixels>>> {
        let mut sizes = self.sizes.borrow_mut();
        if sizes.len() != count || sizes.first().is_some_and(|s| s.height != height) {
            *sizes = Rc::new(vec![gpui::size(Pixels::ZERO, height); count]);
        }
        sizes.clone()
    }

    pub fn render<T: 'static>(
        &self,
        id: &'static str,
        rows: Vec<T>,
        height: Pixels,
        cx: &Context<BenCodeApp>,
        row: impl Fn(&BenCodeApp, usize, &T, &Context<BenCodeApp>) -> AnyElement + 'static,
    ) -> AnyElement {
        let sizes = self.metrics(rows.len(), height);
        gpui::component::v_virtual_list(cx.entity(), id, sizes, move |app, range, _, cx| {
            range.map(|ix| row(app, ix, &rows[ix], cx)).collect()
        })
        .track_scroll(self.handle())
        .size_full()
        .into_any_element()
    }
}

/// What a picker puts in the shared frame.
pub struct SearchPopover<'a> {
    pub id: &'static str,
    pub icon: IconName,
    pub input: &'a Entity<TextInput>,
    /// The close button: its icon and tooltip, and what it does.
    pub close: (IconName, &'static str, Action),
    /// A click outside.
    pub dismiss: Action,
    pub list_height: Pixels,
    /// Shown instead of rows when there are none.
    pub empty: Option<SharedString>,
    pub rows: AnyElement,
    pub footer: Option<AnyElement>,
}

impl SearchPopover<'_> {
    pub fn render(self, cx: &Context<BenCodeApp>) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let (close_icon, close_tip, close) = self.close;
        let dismiss = self.dismiss;
        let search = gpui::component::h_flex()
            .gap_2()
            .px_3()
            .py(px(6.0))
            .border_b_1()
            .border_color(colors.border)
            .child(
                Icon::new(self.icon)
                    .size(IconSize::Xs)
                    .color(fg.ink(Ink::Muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(Text::Md.px())
                    .child(self.input.clone()),
            )
            .child(
                div()
                    .id(ElementId::from(SharedString::from(format!(
                        "{}-close",
                        self.id
                    ))))
                    .size(px(28.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(fg.fill(Fill::Hover)))
                    .tooltip(Tooltip::text(close_tip))
                    .on_click(cx.listener(move |this, _, _, cx| close(this, cx)))
                    .child(
                        Icon::new(close_icon)
                            .size(IconSize::Sm)
                            .color(fg.ink(Ink::Muted)),
                    ),
            );
        let list = div().p(px(4.0)).map(|el| match self.empty {
            Some(text) => el.child(
                div()
                    .px_2()
                    .py_2()
                    .text_size(Text::Base.px())
                    .text_color(fg.ink(Ink::Secondary))
                    .child(gpui::component::live_region::LiveRegion::new(
                        SharedString::from(format!("{}-status", self.id)),
                        text,
                    )),
            ),
            None => el.h(self.list_height).child(self.rows),
        });
        div()
            .absolute()
            .bottom_full()
            .left_0()
            .right_0()
            .mb_1()
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(colors.border)
            .child(crate::ui::frost::frost(
                crate::ui::frost::POPOVER_RADIUS,
                cx,
            ))
            .shadow_xl()
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| dismiss(this, cx)))
            .child(search)
            .child(list)
            .children(self.footer)
            .into_any_element()
    }
}

/// A picker footer action (MonoCode "Manage MCP Servers…").
pub fn footer_action(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    action: Action,
    cx: &Context<BenCodeApp>,
) -> AnyElement {
    let colors = &cx.theme().colors;
    let fg = colors.fg;
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(colors.border)
        .text_size(Text::Base.px())
        .text_color(fg.opacity(0.65))
        .cursor_pointer()
        .hover(move |s| s.bg(fg.fill(Fill::Hover)).text_color(fg))
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
        .child(Icon::new(icon).size(IconSize::Xs))
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_sizes_follow_filter_and_scale_changes() {
        let list = PickerList::default();
        let full = list.metrics(500, px(32.));
        assert!(Rc::ptr_eq(&full, &list.metrics(500, px(32.))));
        assert_eq!(list.metrics(500, px(40.))[499].height, px(40.));
        assert!(list.metrics(0, px(40.)).is_empty());
        assert_eq!(list.metrics(1, px(32.)).len(), 1);
    }
}
