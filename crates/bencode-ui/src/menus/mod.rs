mod aim;
mod draw;
mod hosts;
mod menu;
mod model;
mod point;
pub use hosts::{DropdownMenu, OverflowMenu, SplitButton};
pub use model::{Menu, MenuItem};
pub(crate) use point::{PointMenu, beside, editing_keys, run_on};

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window, div,
        prelude::*, px,
    };

    #[test]
    fn popup_keeps_shortcuts_and_nested_menus_on_the_rich_host() {
        let menu = Menu::new()
            .item(MenuItem::new("Open"))
            .separator()
            .item(MenuItem::check("Pinned", true));
        assert!(menu.supports_popup());
        assert!(
            !menu
                .clone()
                .item(MenuItem::new("Save").keys("⌘S"))
                .supports_popup()
        );
        assert!(
            !Menu::new()
                .item(MenuItem::submenu("More", menu))
                .supports_popup()
        );
    }

    struct Host(usize);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let host = cx.entity().downgrade();
            let menu = Menu::new().item(MenuItem::new("Select").on_click(move |_, cx| {
                host.update(cx, |host, _| host.0 += 1).unwrap();
            }));
            div().size_full().child(
                div()
                    .debug_selector(|| "menu-host".into())
                    .w(px(80.))
                    .child(DropdownMenu::new("menu", "Open", menu)),
            )
        }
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
        cx.run_until_parked();
        assert_eq!(host.read_with(cx, |host, _| host.0), 1);
    }
}
