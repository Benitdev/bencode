//! Transcript UI for Bot Room runs: per-Bot speaker headers on assistant
//! blocks, interactive human approval Gate cards (`room.gate`), and the
//! squad status / turn-budget trailer bar.

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::data_display::Badge;
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*,
};
use serde_json::Value;

use crate::app::BenCodeApp;
use crate::bots::rooms::{
    HANDOFF_FROM_NAME_KEY, RoomGate, RoomRunStatus, SPEAKER_KEY, SPEAKER_NAME_KEY, bot_label,
};
use crate::db::SessionRow;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, Status, Text, Tone as _};

impl BenCodeApp {
    /// Speaker header drawn above the first assistant prose block of a Bot's
    /// turn in a Room thread. Returns `None` for non-room blocks or when the
    /// immediately preceding prose block was already by the same Bot.
    pub(super) fn render_room_speaker_header(
        &self,
        session: &SessionRow,
        ix: usize,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let block = session.blocks.get(ix)?;
        if block.role != "assistant" {
            return None;
        }
        let speaker_id = block.extra.get(SPEAKER_KEY).and_then(Value::as_str)?;
        // Only draw the header when starting a speaker's stretch (first block
        // or previous prose/user block belonged to someone else).
        let prev_same = session.blocks[..ix]
            .iter()
            .rev()
            .find(|b| {
                b.role == "assistant"
                    || (b.role == "user"
                        && b.extra.get("internal").and_then(Value::as_bool) != Some(true))
            })
            .is_some_and(|prev| {
                prev.role == "assistant"
                    && prev.extra.get(SPEAKER_KEY).and_then(Value::as_str) == Some(speaker_id)
            });
        let handoff_from = block
            .extra
            .get(HANDOFF_FROM_NAME_KEY)
            .and_then(Value::as_str);
        if prev_same && handoff_from.is_none() {
            return None;
        }

        let name = block
            .extra
            .get(SPEAKER_NAME_KEY)
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| bot_label(speaker_id, &self.settings.bots));
        let model_label = block
            .turn_model
            .as_ref()
            .and_then(|tm| tm.name.clone().or_else(|| tm.id.clone()));
        let avatar = self
            .bot(speaker_id)
            .map(|bot| crate::ui::figure::figure_still(bot.figure(), 16.0, self.bot_color(bot)));

        let fg = cx.theme().colors.fg;
        Some(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .px_4()
                .pt_2()
                .pb_1()
                .children(avatar)
                .child(
                    div()
                        .text_size(Text::Base.px())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg.ink(Ink::Body))
                        .child(format!("@{name}")),
                )
                .when_some(model_label, |el, label| el.child(Badge::new(label)))
                .when_some(handoff_from, |el, from| {
                    el.child(
                        div()
                            .text_size(Text::Sm.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(format!("← from @{from}")),
                    )
                })
                .into_any_element(),
        )
    }

    /// Interactive approval card for a `room.gate` system block.
    pub(super) fn render_room_gate_card(
        &self,
        session_id: &str,
        gate: &RoomGate,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let resolved = gate.resolved.as_ref();
        let pending = resolved.is_none();
        let accent = if pending {
            Status::Attention.color(fg)
        } else if resolved.is_some_and(|r| r.approved) {
            Status::Done.color(fg)
        } else {
            fg.ink(Ink::Muted)
        };
        let speaker = bot_label(&gate.bot_id, &self.settings.bots);
        let avatar = self
            .bot(&gate.bot_id)
            .map(|bot| crate::ui::figure::figure_still(bot.figure(), 16.0, self.bot_color(bot)));
        let mcp_locked = self.room_mcp_read_only(session_id);

        let choices_row = pending.then(|| {
            let choices = if gate.choices.is_empty() {
                vec!["Approve & Continue".to_string(), "Stop".to_string()]
            } else {
                gate.choices.clone()
            };
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .pt_2()
                .children(choices.into_iter().enumerate().map(|(ix, label)| {
                    let lower = label.to_ascii_lowercase();
                    let is_stop = lower.contains("stop")
                        || lower.contains("reject")
                        || lower.contains("cancel")
                        || lower.contains("deny");
                    let approve = !is_stop && (ix == 0 || lower.contains("approve"));
                    let sid = session_id.to_string();
                    let gid = gate.gate_id.clone();
                    let choice = label.clone();
                    Button::new(
                        SharedString::from(format!("room-gate-{}-{ix}", gate.gate_id)),
                        label,
                    )
                    .size(ControlSize::Sm)
                    .variant(if approve {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Subtle
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.resolve_room_gate(&sid, &gid, &choice, approve, cx)
                    }))
                }))
        });

        div()
            .px_4()
            .py_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .p_3()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(if pending {
                        accent.opacity(0.45)
                    } else {
                        fg.fill(Fill::Line)
                    })
                    .bg(if pending {
                        accent.opacity(0.08)
                    } else {
                        fg.fill(Fill::Faint)
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .children(avatar)
                                    .child(
                                        div()
                                            .text_size(Text::Sm.px())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(accent)
                                            .child(format!("@{speaker} · Room gate")),
                                    ),
                            )
                            .child(if let Some(res) = resolved {
                                Badge::new(res.choice.clone())
                            } else if mcp_locked {
                                Badge::new("MCP Read-Only")
                            } else {
                                Badge::new("Waiting")
                            }),
                    )
                    .child(
                        div()
                            .text_size(Text::Md.px())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg.ink(Ink::Body))
                            .child(gate.title.clone()),
                    )
                    .when(!gate.summary.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(Text::Base.px())
                                .text_color(fg.ink(Ink::Secondary))
                                .child(gate.summary.clone()),
                        )
                    })
                    .when(pending && mcp_locked, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .pt_0p5()
                                .text_size(Text::Sm.px())
                                .text_color(fg.ink(Ink::Muted))
                                .child(
                                    Icon::new(IconName::Lock)
                                        .size(IconSize::Xs)
                                        .color(fg.ink(Ink::Muted)),
                                )
                                .child(
                                    "Backlog & Jira MCP writes stay locked until you approve this gate.",
                                ),
                        )
                    })
                    .children(choices_row),
            )
            .into_any_element()
    }

    /// Compact squad status & budget bar shown in the transcript trailer for
    /// Bot Room threads.
    pub(super) fn render_room_status_bar(
        &self,
        session_id: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.rooms.runs.get(session_id)?;
        let fg = cx.theme().colors.fg;
        let running = self.is_agent_running_in(session_id);
        let avatars = div().flex().items_center().gap(px(2.0)).children(
            state.members.iter().take(4).filter_map(|m| {
                let bot = self.bot(&m.bot_id)?;
                Some(crate::ui::figure::figure_still(
                    bot.figure(),
                    14.0,
                    self.bot_color(bot),
                ))
            }),
        );

        let status_text = match &state.status {
            RoomRunStatus::Running => match state.active_bot_id.as_deref() {
                Some(bot_id) => format!(
                    "Turn {}/{} · @{} working",
                    state.turns_used,
                    state.turn_budget,
                    bot_label(bot_id, &self.settings.bots)
                ),
                None => format!("Turn {}/{}", state.turns_used, state.turn_budget),
            },
            RoomRunStatus::WaitingGate { gate } => {
                format!("Paused at gate: {}", gate.title)
            }
            RoomRunStatus::BudgetReached => {
                format!(
                    "Turn budget reached ({}/{})",
                    state.turns_used, state.turn_budget
                )
            }
            RoomRunStatus::Done { summary } => {
                summary.as_deref().filter(|s| !s.is_empty()).map_or_else(
                    || {
                        format!(
                            "Squad finished ({}/{} turns)",
                            state.turns_used, state.turn_budget
                        )
                    },
                    |s| format!("Done · {s}"),
                )
            }
            RoomRunStatus::Failed { error } => format!("Failed · {error}"),
        };

        let lock_badge = if state.mcp_read_only() {
            Some(Badge::new("MCP Read-Only"))
        } else if state.external_writes_approved {
            Some(Badge::new("MCP Unlocked"))
        } else {
            None
        };

        let sid_continue = session_id.to_string();
        let sid_stop = session_id.to_string();
        let can_continue = matches!(state.status, RoomRunStatus::BudgetReached) && !running;

        Some(
            div()
                .px_4()
                .py_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(fg.fill(Fill::Line))
                        .bg(fg.fill(Fill::Faint))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .child(avatars)
                                .child(
                                    div()
                                        .text_size(Text::Sm.px())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(fg.ink(Ink::Body))
                                        .child(state.room_name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(Text::Sm.px())
                                        .text_color(fg.ink(Ink::Muted))
                                        .child(status_text),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1p5()
                                .children(lock_badge)
                                .when(can_continue, |el| {
                                    el.child(
                                        Button::new(
                                            SharedString::from(format!(
                                                "room-continue-{session_id}"
                                            )),
                                            "Continue (+2 turns)",
                                        )
                                        .size(ControlSize::Sm)
                                        .variant(ButtonVariant::Primary)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.continue_room_budget(&sid_continue, cx)
                                            }),
                                        ),
                                    )
                                })
                                .when(running, |el| {
                                    el.child(
                                        Button::new(
                                            SharedString::from(format!("room-stop-{session_id}")),
                                            "Stop squad",
                                        )
                                        .size(ControlSize::Sm)
                                        .variant(ButtonVariant::Subtle)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.stop_agent(&sid_stop, cx)
                                            }),
                                        ),
                                    )
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Hash of a Room thread's status/turns/gate state so transcript list
    /// re-measures the trailer immediately when the squad progresses.
    pub(super) fn room_trailer_stamp(&self, session_id: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let Some(state) = self.rooms.runs.get(session_id) else {
            return 0;
        };
        let mut h = std::hash::DefaultHasher::new();
        state.turns_used.hash(&mut h);
        state.turn_budget.hash(&mut h);
        state.active_bot_id.hash(&mut h);
        state.external_writes_approved.hash(&mut h);
        state.mcp_read_only().hash(&mut h);
        std::mem::discriminant(&state.status).hash(&mut h);
        if let RoomRunStatus::WaitingGate { gate } = &state.status {
            gate.gate_id.hash(&mut h);
            gate.resolved.is_some().hash(&mut h);
        }
        h.finish()
    }
}
