//! MonoCode `AddRemoteProjectDialog`: "Open folder on a machine". Pick the
//! machine, browse to a folder there (or type its path), Open: it becomes a
//! project of the rail whose threads run on that machine. State and logic:
//! `app/remote.rs`.

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::forms::{Choice, Input, Select};
use bencode_ui::overlays::Dialog;
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::component::breadcrumb::{Breadcrumb, BreadcrumbItem};
use gpui::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, relative, rgb, uniform_list,
};

use crate::app::BenCodeApp;
use crate::ui::app_callback::{app_callback, on_value};
use crate::ui::scale::px;
use crate::ui::settings_modal::SettingsTab;
use crate::ui::tokens::RED_400;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

use super::breadcrumbs::ancestors;

impl BenCodeApp {
    pub fn render_remote_folder_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let dialog = self.remote.folder.as_ref()?;
        let fg = cx.theme().colors.fg;
        let close = app_callback(cx, |this, cx| this.close_remote_folder_dialog(cx));
        let built = Dialog::new("remote-folder", "Open folder on a machine", close).detail(
            "Threads in this project run on that machine, using its checkout and its agents' \
             sign-ins. They keep running when you close BenCode here.",
        );
        let machine = dialog
            .machine
            .as_ref()
            .and_then(|id| self.machines().iter().find(|m| &m.id == id))
            .cloned();
        let Some(machine) = machine else {
            let add = app_callback(cx, |this, cx| {
                this.close_remote_folder_dialog(cx);
                this.open_settings_tab(SettingsTab::Connections, cx);
            });
            return Some(
                built
                    .child(
                        div()
                            .text_size(Text::Base.px())
                            .line_height(relative(1.375))
                            .text_color(fg.ink(Ink::Secondary))
                            .child(
                                "No machines are connected yet. Add one in Settings, then open a \
                                 folder on it here.",
                            ),
                    )
                    .action(|close| {
                        Button::new("remote-folder-cancel", "Cancel")
                            .variant(ButtonVariant::Ghost)
                            .on_click(move |_, window, cx| close(window, cx))
                    })
                    .action(move |_| {
                        Button::new("remote-folder-add-machine", "Add a machine")
                            .primary()
                            .on_click(move |_, window, cx| add(window, cx))
                    })
                    .into_any_element(),
            );
        };

        let picker: AnyElement = if self.machines().len() > 1 {
            let machines = self
                .machines()
                .iter()
                .map(|m| Choice::new(m.id.clone(), m.name.clone()));
            Select::new("remote-folder-machine", machines)
                .label("Machine")
                .selected(machine.id.clone())
                .on_change(on_value(cx, |this, id, cx| {
                    this.pick_remote_folder_machine(id, cx)
                }))
                .into_any_element()
        } else {
            div()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Secondary))
                .child("On ")
                .child(
                    div()
                        .text_color(fg.ink(Ink::Strong))
                        .child(machine.name.clone()),
                )
                .flex()
                .into_any_element()
        };

        let crumbs = dialog.listing.as_ref().map(|listing| {
            Breadcrumb::new()
                .id("remote-folder-ancestors")
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .children(
                    ancestors(&listing.path)
                        .into_iter()
                        .map(|(name, path)| {
                            let item = BreadcrumbItem::new(name.to_owned()).min_w_0().truncate();
                            if path == listing.path.trim_end_matches('/') || listing.path == "/" {
                                return item;
                            }
                            let machine_id = machine.id.clone();
                            let path = path.to_owned();
                            item.on_click(cx.listener(move |this, _, _, cx| {
                                this.browse_remote_folder(&machine_id, Some(path.clone()), cx);
                            }))
                        })
                        .collect::<Vec<_>>(),
                )
        });
        let quiet = move |text: &'static str| {
            gpui::component::h_flex()
                .px_2()
                .h(px(32.0))
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Muted))
                .child(gpui::component::live_region::LiveRegion::new(
                    "remote-folder-status",
                    text,
                ))
                .into_any_element()
        };
        let mut list = div()
            .min_h(px(96.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(fg.fill(Fill::Strong));
        if let Some(listing) = &dialog.listing {
            let count = listing.row_count();
            let rows = cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let Some(listing) = this.remote.folder.as_ref().and_then(|d| d.listing.as_ref())
                else {
                    return Vec::new();
                };
                range
                    .map(|ix| {
                        let Some((name, path)) = listing.row(ix) else {
                            return quiet("No subfolders");
                        };
                        let machine_id = machine.id.clone();
                        let path = gpui::SharedString::from(path);
                        let target = path.clone();
                        let open = app_callback(cx, move |this, cx| {
                            this.browse_remote_folder(&machine_id, Some(target.to_string()), cx)
                        });
                        gpui::component::h_flex()
                            .id(("remote-folder", ix))
                            .tooltip(move |window, cx| {
                                gpui::component::tooltip::Tooltip::new(path.clone())
                                    .build(window, cx)
                            })
                            .gap_2()
                            .px_2()
                            .h(px(32.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .text_size(Text::Base.px())
                            .text_color(fg.opacity(0.75))
                            .hover(move |s| s.bg(fg.fill(Fill::Selected)).text_color(fg))
                            .on_click(move |_, window, cx| open(window, cx))
                            .child(
                                Icon::new(IconName::Folder)
                                    .size(IconSize::Xs)
                                    .color(fg.ink(Ink::Muted)),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(IconSize::Xs)
                                    .color(fg.ink(Ink::Faint)),
                            )
                            .into_any_element()
                    })
                    .collect()
            });
            let scroll = &dialog.scroll;
            list = list
                .h(px((count as f32 * 32.0 + 10.0).clamp(96.0, 320.0)))
                .child(crate::ui::scrollbar::framed(
                    "remote-folder-scrollbar",
                    scroll,
                    uniform_list("remote-folder-list", count, rows)
                        .track_scroll(scroll)
                        .size_full()
                        .p(px(4.0))
                        .pr(px(4.0) + crate::ui::scrollbar::gutter(scroll)),
                ));
        } else if dialog.loading {
            list = list.child(quiet("Loading folders…"));
        }
        let red_400: Hsla = rgb(RED_400).into();
        let body = gpui::component::v_flex()
            .gap_3()
            .child(picker)
            .child(Input::new(&self.remote.path_input))
            .children(crumbs)
            .child(list)
            .children(dialog.error.clone().map(|error| {
                gpui::component::live_region::LiveRegion::new("remote-folder-error", error)
                    .assertive()
                    .text_size(Text::Base.px())
                    .line_height(relative(1.375))
                    .text_color(red_400.opacity(0.9))
            }));
        let typed = !self.remote.path_input.read(cx).text().trim().is_empty();
        let opening = dialog.opening;
        let open = app_callback(cx, |this, cx| this.open_remote_folder(cx));
        Some(
            built
                .child(body)
                .action(|close| {
                    Button::new("remote-folder-cancel", "Cancel")
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, window, cx| close(window, cx))
                })
                .action(move |_| {
                    Button::new(
                        "remote-folder-open",
                        if opening { "Opening…" } else { "Open" },
                    )
                    .primary()
                    .disabled(opening || !typed)
                    .on_click(move |_, window, cx| open(window, cx))
                })
                .into_any_element(),
        )
    }
}
