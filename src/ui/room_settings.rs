//! Bot Rooms management UI: the `Bot rooms` group in Settings › Bots,
//! plus the frosted New / Edit Room dialog and Delete confirmation.

use bencode_ui::buttons::{Button, ButtonVariant, IconButton};
use bencode_ui::data_display::Badge;
use bencode_ui::forms::Switch;
use bencode_ui::overlays::{ConfirmDialog, Dialog};
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::component::{Sizable, input::Input};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*,
};

use crate::app::BenCodeApp;
use crate::bots::rooms::{MAX_MEMBERS, MAX_TURN_BUDGET, MIN_MEMBERS, MIN_TURN_BUDGET, bot_label};
use crate::ui::app_callback::app_callback;
use crate::ui::scale::px;
use crate::ui::settings_parts::{SettingsGroup, SettingsRow};
use crate::ui::tokens::{Fill, Ink, Status, Text, Tone as _};

impl BenCodeApp {
    /// Settings › Bots › Bot rooms group.
    pub(crate) fn render_settings_bot_rooms(&self, cx: &Context<Self>) -> SettingsGroup {
        let can_create = self.settings.bots.len() >= MIN_MEMBERS;
        let create_btn = Button::new("bot-room-new", "New room")
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Subtle)
            .icon(IconName::Plus)
            .disabled(!can_create)
            .on_click(cx.listener(|this, _, window, cx| this.open_new_room_editor(window, cx)));

        let group = SettingsGroup::new("Bot rooms").description(
            "Pair 2–6 bots (across harnesses, models and accounts) to collaborate sequentially \
             on one shared git worktree — triggered manually or automatically by Backlog, Jira \
             and GitHub Automations.",
        );

        let mut rows: Vec<AnyElement> = Vec::new();
        for room in &self.settings.bot_rooms {
            let id_edit = room.id.clone();
            let id_del = room.id.clone();
            let member_names: Vec<String> = room
                .members
                .iter()
                .map(|m| {
                    let name = bot_label(&m.bot_id, &self.settings.bots);
                    if m.bot_id == room.entry_bot_id {
                        format!("@{name} (entry)")
                    } else {
                        format!("@{name}")
                    }
                })
                .collect();
            let lock_note = if room.require_gate_before_external {
                " · MCP read-only until gate"
            } else {
                ""
            };
            let description = format!(
                "{} · {} turns{lock_note}",
                member_names.join(" → "),
                room.clamped_budget()
            );

            let avatars = gpui::component::h_flex().gap(px(2.0)).children(
                room.members.iter().take(3).filter_map(|m| {
                    let bot = self.bot(&m.bot_id)?;
                    Some(crate::ui::figure::figure_still(
                        bot.figure(),
                        14.0,
                        self.bot_color(bot),
                    ))
                }),
            );

            rows.push(
                SettingsRow::new(room.display_name().to_string())
                    .leading(avatars)
                    .description(description)
                    .control(
                        gpui::component::h_flex()
                            .gap_1()
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("bot-room-edit-{}", room.id)),
                                    IconName::Pencil,
                                )
                                .size(ControlSize::Sm)
                                .variant(ButtonVariant::Ghost)
                                .tooltip("Edit room")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_edit_room_editor(&id_edit, window, cx)
                                    },
                                )),
                            )
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("bot-room-delete-{}", room.id)),
                                    IconName::Trash2,
                                )
                                .size(ControlSize::Sm)
                                .variant(ButtonVariant::Ghost)
                                .tooltip("Delete room")
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.request_delete_room(&id_del, cx),
                                )),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let action_desc = if can_create {
            "Use a room as the target of any Automation in the Automations view."
        } else {
            "Create at least 2 bots first to assemble a Bot Room."
        };
        rows.push(
            SettingsRow::new("Create a room")
                .description(action_desc)
                .control(create_btn)
                .into_any_element(),
        );

        group.rows(rows)
    }

    /// Full-window dialogs for Bot Rooms (`BenCodeApp::render`'s `dialogs` list).
    pub(crate) fn render_room_dialogs(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(dialog) = self.render_room_editor_dialog(cx) {
            out.push(dialog);
        }
        if let Some(confirm) = self.render_room_delete_confirm(cx) {
            out.push(confirm);
        }
        out
    }

    fn render_room_editor_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let editor = self.rooms.editor.as_ref()?;
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let editing = editor.id.is_some();
        let title = if editing {
            "Edit Bot Room"
        } else {
            "New Bot Room"
        };

        let member_rows: Vec<AnyElement> = self
            .settings
            .bots
            .iter()
            .map(|bot| {
                let bot_id = bot.id.clone();
                let selected = editor.members.iter().any(|m| m.bot_id == bot_id);
                let is_entry = selected && editor.entry_bot_id == bot_id;
                let full = !selected && editor.members.len() >= MAX_MEMBERS;
                let bot_model = bot
                    .session_id
                    .as_deref()
                    .and_then(|sid| self.sessions.iter().find(|s| s.id == sid))
                    .map(|s| crate::harness::catalog::label_for(&s.model))
                    .unwrap_or_else(|| "Default model".into());
                let toggle_id = bot_id.clone();
                let entry_id = bot_id.clone();
                let role_input = selected
                    .then(|| editor.role_inputs.get(&bot_id).cloned())
                    .flatten();

                gpui::component::v_flex()
                    .gap_1p5()
                    .p_2()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if selected {
                        colors.accent.opacity(0.45)
                    } else {
                        fg.fill(Fill::Line)
                    })
                    .bg(if selected {
                        colors.accent.opacity(0.06)
                    } else {
                        fg.fill(Fill::Faint)
                    })
                    .child(
                        gpui::component::h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .id(SharedString::from(format!("room-member-toggle-{bot_id}")))
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .when(!full, |el| {
                                        el.on_click(cx.listener(move |this, _, window, cx| {
                                            this.toggle_room_editor_member(&toggle_id, window, cx)
                                        }))
                                    })
                                    .child(
                                        Icon::new(if selected {
                                            IconName::Check
                                        } else {
                                            IconName::Plus
                                        })
                                        .size(IconSize::Xs)
                                        .color(
                                            if selected {
                                                colors.accent
                                            } else {
                                                fg.ink(Ink::Muted)
                                            },
                                        ),
                                    )
                                    .child(crate::ui::figure::figure_still(
                                        bot.figure(),
                                        16.0,
                                        self.bot_color(bot),
                                    ))
                                    .child(
                                        div()
                                            .text_size(Text::Base.px())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(fg.ink(Ink::Body))
                                            .truncate()
                                            .child(bot.display_name()),
                                    )
                                    .child(Badge::new(bot_model)),
                            )
                            .when(selected, |el| {
                                el.child(
                                    div().flex_none().child(
                                        Button::new(
                                            SharedString::from(format!("room-entry-{bot_id}")),
                                            if is_entry { "Entry" } else { "Make entry" },
                                        )
                                        .size(ControlSize::Sm)
                                        .variant(if is_entry {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Ghost
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.set_room_editor_entry(&entry_id, cx)
                                            }),
                                        ),
                                    ),
                                )
                            }),
                    )
                    .when_some(role_input, |el, input| {
                        el.child(
                            Input::new(&input)
                                .accessibility_id(format!("room-role-{bot_id}"))
                                .aria_label("Bot role")
                                .small(),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        let gate_switch = {
            let entity = cx.entity().downgrade();
            Switch::new("room-editor-gate", editor.require_gate_before_external).on_change(
                move |on, _, cx| {
                    if let Err(err) =
                        entity.update(cx, |this, cx| this.set_room_editor_gate(on, cx))
                    {
                        log::debug!("room gate switch after app drop: {err:#}");
                    }
                },
            )
        };

        let budget = editor.turn_budget;
        let body = gpui::component::v_flex()
            .gap_3()
            .w_full()
            .min_w_0()
            .child(
                gpui::component::v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(Text::Sm.px())
                            .text_color(fg.ink(Ink::Secondary))
                            .child("Room name"),
                    )
                    .child(
                        Input::new(&editor.name_input)
                            .accessibility_id("room-name")
                            .aria_label("Room name")
                            .small(),
                    ),
            )
            .child(
                gpui::component::v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(Text::Sm.px())
                            .text_color(fg.ink(Ink::Secondary))
                            .child("Description"),
                    )
                    .child(
                        Input::new(&editor.description_input)
                            .accessibility_id("room-description")
                            .aria_label("Room description")
                            .small(),
                    ),
            )
            .child(
                gpui::component::v_flex()
                    .gap_1p5()
                    .child(
                        gpui::component::h_flex().justify_between().child(
                            div()
                                .text_size(Text::Sm.px())
                                .text_color(fg.ink(Ink::Secondary))
                                .child(format!(
                                    "Members ({}/{MAX_MEMBERS}, pick at least {MIN_MEMBERS})",
                                    editor.members.len()
                                )),
                        ),
                    )
                    .children(member_rows),
            )
            .child(
                gpui::component::h_flex()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(Text::Base.px())
                                    .text_color(fg.ink(Ink::Body))
                                    .child("Turn budget per run"),
                            )
                            .child(
                                div()
                                    .text_size(Text::Sm.px())
                                    .text_color(fg.ink(Ink::Muted))
                                    .child("Caps Bot-to-Bot hand-offs to prevent infinite loops."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1()
                            .child(
                                IconButton::new("room-budget-dec", IconName::Minus)
                                    .size(ControlSize::Sm)
                                    .variant(ButtonVariant::Subtle)
                                    .disabled(budget <= MIN_TURN_BUDGET)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.step_room_editor_budget(-1, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .w(px(32.0))
                                    .text_center()
                                    .text_size(Text::Base.px())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .child(format!("{budget}")),
                            )
                            .child(
                                IconButton::new("room-budget-inc", IconName::Plus)
                                    .size(ControlSize::Sm)
                                    .variant(ButtonVariant::Subtle)
                                    .disabled(budget >= MAX_TURN_BUDGET)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.step_room_editor_budget(1, cx)
                                    })),
                            ),
                    ),
            )
            .child(
                gpui::component::h_flex()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(Text::Base.px())
                                    .text_color(fg.ink(Ink::Body))
                                    .child("Lock Backlog & Jira MCP writes until gate"),
                            )
                            .child(
                                div()
                                    .text_size(Text::Sm.px())
                                    .text_color(fg.ink(Ink::Muted))
                                    .child(
                                        "Triggered runs keep Backlog & Jira MCP strictly read-only \
                                         (and instruct bots not to push or open PRs) until you \
                                         approve a room.gate.",
                                    ),
                            ),
                    )
                    .child(div().flex_none().child(gate_switch)),
            )
            .children(editor.error.clone().map(|error| {
                div()
                    .text_size(Text::Sm.px())
                    .text_color(Status::Failed.color(fg))
                    .child(error)
            }));

        let close = app_callback(cx, |this, cx| this.close_room_editor(cx));
        let save = app_callback(cx, |this, cx| this.save_room_editor(cx));
        Some(
            Dialog::new("bot-room-editor", title, close)
                .detail("Each bot keeps its own harness, model, account, soul and memory.")
                .child(body)
                .action(|close| {
                    Button::new("room-editor-cancel", "Cancel")
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, window, cx| close(window, cx))
                })
                .action(move |_| {
                    Button::new(
                        "room-editor-save",
                        if editing { "Save room" } else { "Create room" },
                    )
                    .variant(ButtonVariant::Primary)
                    .on_click(move |_, window, cx| save(window, cx))
                })
                .into_any_element(),
        )
    }

    fn render_room_delete_confirm(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let id = self.rooms.pending_delete.clone()?;
        let name = self
            .room_by_id(&id)
            .map(|r| r.display_name().to_string())
            .unwrap_or_else(|| id.clone());
        let cancel = app_callback(cx, |this, cx| {
            this.rooms.pending_delete = None;
            cx.notify();
        });
        let confirm = app_callback(cx, |this, cx| this.confirm_delete_room(cx));
        Some(
            ConfirmDialog::new(
                "bot-room-delete-confirm",
                format!("Delete {name}?"),
                "Existing threads and worktrees stay intact, but automations targeting this room \
                 will need a new target before running again.",
                cancel,
            )
            .confirm("Delete room")
            .destructive()
            .on_confirm(confirm)
            .into_any_element(),
        )
    }
}
