mod aim;
mod draw;
mod hosts;
mod menu;
mod model;
mod point;
mod row;
pub use hosts::{DropdownMenu, OverflowMenu, SplitButton};
pub use model::{Menu, MenuItem};
pub(crate) use point::{PointMenu, beside, editing_keys, run_on};
pub use row::{MenuRow, RowLook};

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window, div,
        prelude::*, px,
    };

    struct Host(usize);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let host = cx.entity().downgrade();
            let menu = Menu::new().item(MenuItem::new("Select").on_click(move |_, cx| {
                host.update(cx, |host, _| host.0 += 1).unwrap();
            }));
            div()
                .size_full()
                .flex()
                .items_start()
                .child(
                    div()
                        .flex()
                        .debug_selector(|| "split-host".into())
                        .child(SplitButton::new("split", "Open", menu.clone())),
                )
                .child(
                    div()
                        .debug_selector(|| "menu-host".into())
                        .w(px(80.))
                        .child(DropdownMenu::new("menu", "Open", menu)),
                )
        }
    }

    #[gpui::test]
    fn dropdown_and_split_button_share_menu_layout(cx: &mut TestAppContext) {
        cx.update(crate::init_for_tests);
        let (_, cx) = cx.add_window_view(|_, _| Host(0));
        cx.run_until_parked();
        let split = cx.debug_bounds("split-host").unwrap();
        cx.simulate_click(
            gpui::point(split.right() - px(12.), split.center().y),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        let panel = cx.debug_bounds("menu-panel-0").unwrap();
        let row = cx.debug_bounds("menu-row-Select").unwrap();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel-0").is_none());
        let at = cx.debug_bounds("menu-host").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("menu-panel-0").unwrap().size, panel.size);
        assert_eq!(cx.debug_bounds("menu-row-Select").unwrap().size, row.size);
    }

    #[gpui::test]
    fn dropdown_runs_the_selected_action_once(cx: &mut TestAppContext) {
        cx.update(crate::init_for_tests);
        let (host, cx) = cx.add_window_view(|_, _| Host(0));
        cx.run_until_parked();
        let at = cx.debug_bounds("menu-host").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.run_until_parked();
        assert_eq!(host.read_with(cx, |host, _| host.0), 1);
    }

    /// Rows the app draws in a menu of its own, counting their presses.
    struct Rows([usize; 2]);
    impl Render for Rows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let row = |ix: usize, disabled| {
                MenuRow::new(("own-row", ix), "Rename")
                    .look(RowLook::Context)
                    .disabled(disabled)
                    .build(cx)
                    .debug_selector(move || format!("own-row-{ix}"))
                    .on_click(cx.listener(move |this, _, _, _| this.0[ix] += 1))
            };
            div()
                .w(px(200.))
                .flex()
                .flex_col()
                .child(row(0, false))
                .child(row(1, true))
        }
    }

    #[gpui::test]
    fn a_row_fills_its_menu_and_a_disabled_one_takes_no_press(cx: &mut TestAppContext) {
        cx.update(crate::init_for_tests);
        let (rows, cx) = cx.add_window_view(|_, _| Rows([0; 2]));
        cx.run_until_parked();
        for selector in ["own-row-0", "own-row-1"] {
            let row = cx.debug_bounds(selector).unwrap();
            assert_eq!(row.size, gpui::size(px(200.), px(28.)));
            cx.simulate_click(row.center(), gpui::Modifiers::none());
        }
        rows.read_with(cx, |rows, _| assert_eq!(rows.0, [1, 0]));
    }
}
