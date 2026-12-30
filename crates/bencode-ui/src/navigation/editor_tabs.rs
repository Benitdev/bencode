use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, EntityId, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Point, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, prelude::*,
};

use super::TabOverflowMenu;
use crate::{
    buttons::{ButtonVariant, IconButton},
    forms::Choice,
    i18n,
    primitives::{DragGhost, Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, TextSize},
    typography::Ellipsis,
};

/// One open document: its id, title and state.
#[derive(Clone, Debug)]
pub struct EditorTab {
    id: SharedString,
    title: SharedString,
    tooltip: Option<SharedString>,
    icon: Option<IconName>,
    dirty: bool,
    pinned: bool,
    preview: bool,
}

impl EditorTab {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            tooltip: None,
            icon: None,
            dirty: false,
            pinned: false,
            preview: false,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// Unsaved work: a dot that turns into the close button on hover.
    pub fn dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// A tab the next preview replaces, shown in italics.
    pub fn preview(mut self, preview: bool) -> Self {
        self.preview = preview;
        self
    }
}

struct TabDrag {
    owner: EntityId,
    from: usize,
}

type OnTab = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;
type OnReorder = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;
type OnMenu = Rc<dyn Fn(&SharedString, Point<Pixels>, &mut Window, &mut App)>;

/// Document tabs: close, pin, drag to reorder, keep a preview. Every tab is listed at the end.
#[derive(IntoElement)]
pub struct EditorTabs {
    id: ElementId,
    tabs: Vec<EditorTab>,
    selected: Option<SharedString>,
    on_select: Option<OnTab>,
    on_close: Option<OnTab>,
    on_pin: Option<OnTab>,
    on_keep: Option<OnTab>,
    on_reorder: Option<OnReorder>,
    on_menu: Option<OnMenu>,
}

impl EditorTabs {
    pub fn new(id: impl Into<ElementId>, tabs: impl IntoIterator<Item = EditorTab>) -> Self {
        Self {
            id: id.into(),
            tabs: tabs.into_iter().collect(),
            selected: None,
            on_select: None,
            on_close: None,
            on_pin: None,
            on_keep: None,
            on_reorder: None,
            on_menu: None,
        }
    }

    pub fn selected(mut self, id: impl Into<SharedString>) -> Self {
        self.selected = Some(id.into());
        self
    }

    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// The close button, a middle click, or the button over a dirty dot.
    pub fn on_close(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    /// A double click on a preview tab, which keeps it open.
    pub fn on_keep(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_keep = Some(Rc::new(handler));
        self
    }

    /// Reports `(from, to)` when a tab is dropped on another.
    pub fn on_reorder(
        mut self,
        handler: impl Fn(usize, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_reorder = Some(Rc::new(handler));
        self
    }

    /// A right click on a tab, with the window point it landed on, where
    /// the caller opens its menu.
    pub fn on_menu(
        mut self,
        handler: impl Fn(&SharedString, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_menu = Some(Rc::new(handler));
        self
    }
}

fn run(handler: &Option<OnTab>, what: &str, id: &SharedString, window: &mut Window, cx: &mut App) {
    log::info!("editor tabs: {what} {id}");
    if let Some(handler) = handler {
        handler(id, window, cx);
    }
}

impl RenderOnce for EditorTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let owner = window
            .use_keyed_state((self.id.clone(), "drag"), cx, |_, _| ())
            .entity_id();
        let scroll = window
            .use_keyed_state((self.id.clone(), "scroll"), cx, |_, _| ScrollHandle::new())
            .read(cx)
            .clone();
        let chosen = self
            .selected
            .as_ref()
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == *id));
        let followed = window.use_keyed_state((self.id.clone(), "followed"), cx, |_, _| {
            None::<Option<SharedString>>
        });
        let follow = (followed.read(cx).as_ref() != Some(&self.selected))
            .then(|| (followed, self.selected.clone(), scroll.clone()));
        let theme = cx.theme();
        let colors = &theme.colors;
        let wide = theme.tab_width().1;
        let tabs: Vec<AnyElement> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| {
                let on = chosen == Some(ix);
                let group = SharedString::from(format!("editor-tab-{}", tab.id));
                let fg = if on { colors.fg } else { colors.fg_muted };
                let (select, keep, close) = (
                    self.on_select.clone(),
                    self.on_keep.clone(),
                    self.on_close.clone(),
                );
                let (id, middle_id, preview) = (tab.id.clone(), tab.id.clone(), tab.preview);
                let slot_id = tab.id.clone();
                let slot: AnyElement = if tab.pinned {
                    let pin = self.on_pin.clone();
                    IconButton::new(("pin", ix), IconName::Pin)
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip(i18n::text(cx, "tabs.unpin", &[]))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            run(&pin, "unpin", &slot_id, window, cx);
                        })
                        .into_any_element()
                } else {
                    let close_button = {
                        let close = self.on_close.clone();
                        IconButton::new(("close", ix), IconName::X)
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .tooltip(i18n::text(cx, "dialog.close", &[]))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                run(&close, "close", &slot_id, window, cx);
                            })
                    };
                    let hidden = tab.dirty || !on;
                    div()
                        .relative()
                        .flex_none()
                        .size(theme.control_height(ControlSize::Sm))
                        .when(tab.dirty, |slot| {
                            slot.child(
                                div()
                                    .absolute()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .group_hover(group.clone(), |style| style.invisible())
                                    .child(div().size(theme.status_dot()).rounded_full().bg(fg)),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .size_full()
                                // Clear, not hidden: it still takes a press.
                                .when(hidden, |cover| {
                                    cover
                                        .opacity(0.)
                                        .group_hover(group.clone(), |style| style.opacity(1.))
                                })
                                .child(close_button),
                        )
                        .into_any_element()
                };
                let reorder = self.on_reorder.clone();
                let menu = self.on_menu.clone().map(|menu| (menu, tab.id.clone()));
                let (title, icon, edge) = (tab.title.clone(), tab.icon, colors.focus);
                let active_fill = colors.fg.opacity(if theme.is_dark() { 0.09 } else { 0.07 });
                let hover_fill = colors
                    .fg
                    .opacity(if theme.is_dark() { 0.05 } else { 0.045 });
                gpui::base::Tab::new(tab.id.clone())
                    .selected(on)
                    .set_position(ix + 1, self.tabs.len())
                    .accessibility_label(tab.title.clone())
                    .when_some(tab.tooltip.clone(), |el, text| {
                        el.tooltip(Tooltip::text(text))
                    })
                    .group(group)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .max_w(wide)
                    .h(gpui::px(26.0))
                    .pl_2p5()
                    .pr_1()
                    .rounded(gpui::px(7.0))
                    .text_size(theme.text_size(TextSize::Sm))
                    .text_color(fg)
                    .map(|el| {
                        if on {
                            el.bg(active_fill).font_weight(gpui::FontWeight::MEDIUM)
                        } else {
                            el.hover(move |style| style.bg(hover_fill).text_color(colors.fg))
                        }
                    })
                    .when(preview, |el| el.italic())
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                        run(&close, "close", &middle_id, window, cx)
                    })
                    .when_some(menu, |el, (menu, menu_id)| {
                        el.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                            cx.stop_propagation();
                            log::info!("editor tabs: menu {menu_id}");
                            menu(&menu_id, event.position, window, cx);
                        })
                    })
                    .on_click(move |event, window, cx| {
                        if preview && event.click_count() == 2 {
                            run(&keep, "keep", &id, window, cx);
                        } else {
                            run(&select, "select", &id, window, cx);
                        }
                    })
                    .when_some(reorder, |el, reorder| {
                        el.on_drag(TabDrag { owner, from: ix }, move |_, _, _, cx| {
                            DragGhost::new(title.clone(), icon, cx)
                        })
                        .drag_over::<TabDrag>(move |style, drag, _, _| {
                            if drag.owner == owner {
                                style.border_1().border_color(edge)
                            } else {
                                style
                            }
                        })
                        .on_drop(move |drag: &TabDrag, window, cx| {
                            if drag.owner == owner && drag.from != ix {
                                log::info!("editor tabs: move {} -> {ix}", drag.from);
                                reorder(drag.from, ix, window, cx);
                            }
                        })
                    })
                    // A press leaves the keyboard where it was. Kit's tab takes it
                    // in its own handler, which only a child's runs ahead of.
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default()
                            }),
                    )
                    .when_some(tab.icon, |el, icon| {
                        el.child(Icon::new(icon).size(IconSize::Sm).color(fg))
                    })
                    .child(Ellipsis::new(tab.title.clone()))
                    .child(slot)
                    .into_any_element()
            })
            .collect();
        let listed: Vec<Choice> = self
            .tabs
            .iter()
            .map(|tab| {
                let choice = Choice::new(tab.id.clone(), tab.title.clone());
                match tab.icon {
                    Some(icon) => choice.icon(icon),
                    None => choice,
                }
            })
            .collect();
        let overflow = (!listed.is_empty()).then(|| {
            let select = self.on_select.clone();
            let menu = TabOverflowMenu::new((self.id.clone(), "overflow"), listed)
                .on_select(move |id, window, cx| run(&select, "select", id, window, cx));
            match &self.selected {
                Some(id) => menu.selected(id.clone()),
                None => menu,
            }
        });
        div()
            .id(self.id)
            .flex()
            .items_center()
            .h(gpui::px(36.0))
            .px_2()
            .gap_1()
            .child(
                gpui::base::Tabs::new("strip")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .children(tabs)
                    .children(follow.map(|(followed, selected, scroll)| {
                        canvas(
                            move |_, window, cx| {
                                if scroll.bounds().size.width <= Pixels::ZERO {
                                    return;
                                }
                                followed.update(cx, |followed, _| *followed = Some(selected));
                                if let Some(ix) = chosen {
                                    scroll.scroll_to_item(ix);
                                    window.request_animation_frame();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                    })),
            )
            .children(overflow.map(|menu| div().flex_none().child(menu)))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, FocusHandle, Modifiers, Render, TestAppContext, VisualTestContext, point, px,
    };

    use super::*;
    use crate::theme::Theme;

    struct Editor {
        typing: FocusHandle,
        log: Vec<String>,
    }

    impl Render for Editor {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let log = |what: &'static str| {
                let view = cx.entity();
                move |id: &SharedString, _: &mut Window, cx: &mut App| {
                    view.update(cx, |view, _| view.log.push(format!("{what} {id}")))
                }
            };
            let view = cx.entity();
            div()
                .size_full()
                .child(
                    EditorTabs::new("tabs", ["a", "b"].map(|id| EditorTab::new(id, id)))
                        .selected("a")
                        .on_select(log("select"))
                        .on_close(log("close"))
                        .on_reorder(move |from, to, _, cx| {
                            view.update(cx, |view, _| view.log.push(format!("{from} to {to}")))
                        }),
                )
                .child(div().track_focus(&self.typing).size_full())
        }
    }

    fn frame(cx: &mut VisualTestContext) {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_tab_takes_its_click_and_leaves_the_keyboard(cx: &mut TestAppContext) {
        cx.update(Theme::init);
        let (view, cx) = cx.add_window_view(|_, cx| Editor {
            typing: cx.focus_handle(),
            log: Vec::new(),
        });
        let typing = view.read_with(cx, |view, _| view.typing.clone());
        cx.update(|window, cx| window.focus(&typing, cx));
        frame(cx);
        let mut drag = |from: f32, to: f32| {
            let (none, left) = (Modifiers::none(), Some(MouseButton::Left));
            let (from, to) = (point(px(from), px(18.)), point(px(to), px(18.)));
            cx.simulate_mouse_move(from, None, none);
            cx.simulate_mouse_down(from, MouseButton::Left, none);
            frame(cx);
            if from != to {
                for step in 1..=4 {
                    cx.simulate_mouse_move(from + (to - from) * (step as f32 / 4.), left, none);
                    frame(cx);
                }
            }
            cx.simulate_mouse_up(to, MouseButton::Left, none);
            frame(cx);
            assert!(cx.update(|window, _| typing.is_focused(window)));
        };
        // The first tab starts at 8 and each is some 50 wide, its button last.
        drag(20., 20.);
        drag(20., 75.);
        let mut close = 0.;
        for x in (24..60).step_by(4) {
            close = x as f32;
            drag(close, close);
        }
        assert!(close > 0.);
        let log = view.read_with(cx, |view, _| view.log.clone());
        assert_eq!(log[..2], ["select a", "0 to 1"]);
        assert!(log.iter().any(|did| did == "close a"), "{log:?}");
    }
}
