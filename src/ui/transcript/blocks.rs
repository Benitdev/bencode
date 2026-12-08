//! Standalone transcript rows: the user's message, the agent's answer,
//! notices, and the footer a finished turn leaves (MonoCode
//! `TranscriptBlock`, `UserMessage`, `TurnDuration`).

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, div,
};

use crate::ui::scale::px;
use jiff::Timestamp;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use super::markdown::{AgentMarkdown, ParsedMarkdown, Tone};
use super::selection::{PlainText, SegCtx};
use super::turns::{self, TurnLayout};
use crate::app::{BenCodeApp, now_ms};
use crate::db::SessionRow;
use crate::ui::attachment_chip::{ChipFile, attachment_chip};
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};
use crate::ui::transcript::selection::OwnsPress;

/// MonoCode's transcript column (`max-w-4xl`).
pub const MESSAGE_MAX_WIDTH: f32 = 896.0;
/// MonoCode's user bubble width (`min(100%, 36rem)`).
const USER_BUBBLE_MAX_WIDTH: f32 = 576.0;
/// Long messages clamp to this many lines until "Show more".
const CLAMP_LINES: usize = 4;
/// The user bubble's line height.
const LINE_HEIGHT: f32 = 22.0;
/// How long a copy button shows its check (MonoCode).
const COPIED_FOR: Duration = Duration::from_secs(2);
/// Rough characters per bubble line, to tell when a message needs the clamp.
const CHARS_PER_LINE: usize = 72;

/// One pre-parsed block of a settled markdown reply.
pub fn markdown_part(
    id: SharedString,
    parsed: Arc<ParsedMarkdown>,
    part: usize,
    tone: Tone,
    select: SegCtx,
    cx: &Context<BenCodeApp>,
) -> AnyElement {
    let app = cx.entity().downgrade();
    AgentMarkdown::parsed_part(id, parsed, part)
        .tone(tone)
        .selectable(select)
        .on_open_file(Rc::new(move |path, line, window, cx| {
            let opened = app.update(cx, |this, cx| {
                this.open_file_reference(path, line, window, cx)
            });
            if let Err(err) = opened {
                log::debug!("markdown file link after app drop: {err:#}");
            }
        }))
        .into_any_element()
}

/// Renders all blocks of an already-parsed settled markdown reply.
pub fn markdown_parsed(
    id: SharedString,
    parsed: Arc<ParsedMarkdown>,
    tone: Tone,
    select: SegCtx,
    cx: &Context<BenCodeApp>,
) -> AnyElement {
    let app = cx.entity().downgrade();
    AgentMarkdown::parsed(id, parsed)
        .tone(tone)
        .selectable(select)
        .on_open_file(Rc::new(move |path, line, window, cx| {
            let opened = app.update(cx, |this, cx| {
                this.open_file_reference(path, line, window, cx)
            });
            if let Err(err) = opened {
                log::debug!("markdown file link after app drop: {err:#}");
            }
        }))
        .into_any_element()
}

/// The agent's markdown in MonoCode's ink for `tone`; the files it names
/// open in the editor.
pub fn markdown(
    id: SharedString,
    text: &str,
    live: Option<Duration>,
    tone: Tone,
    select: SegCtx,
    cx: &Context<BenCodeApp>,
) -> AnyElement {
    // A Bot's reply that is only a reaction (MonoCode `monoReaction`)
    // reads as its emoji, not as the tag that carries it.
    if let Some(emoji) = crate::bots::bot_reaction(text) {
        return div()
            .text_size(px(24.0))
            .line_height(px(32.0))
            .child(emoji.to_string())
            .into_any_element();
    }
    let app = cx.entity().downgrade();
    AgentMarkdown::new(id, text.to_string())
        .live(live)
        .tone(tone)
        .selectable(select)
        .on_open_file(Rc::new(move |path, line, window, cx| {
            let opened = app.update(cx, |this, cx| {
                this.open_file_reference(path, line, window, cx)
            });
            if let Err(err) = opened {
                log::debug!("markdown file link after app drop: {err:#}");
            }
        }))
        .into_any_element()
}

fn muted(color: Hsla, opacity: f32) -> Hsla {
    color.opacity(opacity)
}

/// Local `H:MM` of an epoch-ms time.
fn clock_time(at_ms: i64) -> Option<String> {
    let ts = Timestamp::from_millisecond(at_ms).ok()?;
    let zdt = ts.to_zoned(jiff::tz::TimeZone::system());
    Some(format!("{}:{:02}", zdt.hour(), zdt.minute()))
}

/// Lines a message wraps to, roughly, to decide on the 4-line clamp.
fn approx_lines(text: &str) -> usize {
    text.lines()
        .map(|line| line.chars().count().div_ceil(CHARS_PER_LINE).max(1))
        .sum()
}

/// A 22px icon button for transcript actions.
fn action_button(
    id: String,
    icon: IconName,
    tooltip: &'static str,
    cx: &Context<BenCodeApp>,
    on_click: impl Fn(&mut BenCodeApp, &mut Context<BenCodeApp>) + 'static,
) -> impl IntoElement {
    toggle_action_button(id, icon, tooltip, false, cx, on_click)
}

/// An action that stays lit in the accent colour while `pressed` (MonoCode
/// `edit-last-turn-button`).
fn toggle_action_button(
    id: String,
    icon: IconName,
    tooltip: &'static str,
    pressed: bool,
    cx: &Context<BenCodeApp>,
    on_click: impl Fn(&mut BenCodeApp, &mut Context<BenCodeApp>) + 'static,
) -> impl IntoElement {
    let colors = &cx.theme().colors;
    let hover_bg = muted(colors.fg, 0.08);
    let tint = if pressed {
        colors.accent
    } else {
        muted(colors.fg, 0.4)
    };
    div()
        .id(SharedString::from(id))
        .size(px(22.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .owns_press()
        .when(pressed, |el| el.bg(colors.accent.opacity(0.1)))
        .hover(move |s| s.bg(hover_bg))
        .tooltip(Tooltip::text(tooltip))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(Icon::new(icon).size(IconSize::Xs).color(tint))
}

/// MonoCode `CopyTurnButton`: copies, then shows a check for two seconds.
fn copy_button(
    id: String,
    text: String,
    copied: bool,
    cx: &Context<BenCodeApp>,
) -> impl IntoElement {
    copy_action_button(id, copied, cx, move |_| Some(text.clone()))
}

fn copy_action_button(
    id: String,
    copied: bool,
    cx: &Context<BenCodeApp>,
    read_text: impl Fn(&BenCodeApp) -> Option<String> + 'static,
) -> impl IntoElement {
    let colors = &cx.theme().colors;
    let hover_bg = muted(colors.fg, 0.08);
    let key = id.clone();
    div()
        .id(SharedString::from(id))
        .size(px(22.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .owns_press()
        .hover(move |s| s.bg(hover_bg))
        .tooltip(Tooltip::text(if copied { "Copied" } else { "Copy" }))
        .on_click(cx.listener(move |this, _, _, cx| {
            let Some(text) = read_text(this) else {
                return;
            };
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            this.play_cue(crate::sounds::Cue::Copy);
            this.transcript_ui.copied.insert(key.clone());
            let key = key.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COPIED_FOR).await;
                let reset = this.update(cx, |this, cx| {
                    this.transcript_ui.copied.remove(&key);
                    this.redraw_regions(
                        &[
                            crate::ui::region::Region::Chat,
                            crate::ui::region::Region::Bot,
                        ],
                        cx,
                    );
                });
                if let Err(err) = reset {
                    log::debug!("copy reset after app drop: {err:#}");
                }
            })
            .detach();
            this.redraw_regions(
                &[
                    crate::ui::region::Region::Chat,
                    crate::ui::region::Region::Bot,
                ],
                cx,
            );
        }))
        .child(if copied {
            Icon::new(IconName::Check)
                .size(IconSize::Xs)
                .color(colors.success)
        } else {
            Icon::new(IconName::Copy)
                .size(IconSize::Xs)
                .color(muted(colors.fg, 0.4))
        })
}

fn dot(cx: &App) -> impl IntoElement {
    div()
        .size(px(3.0))
        .flex_none()
        .rounded_full()
        .bg(muted(cx.theme().colors.fg, 0.25))
}

impl BenCodeApp {
    /// Block `ix` on its own row. `live` is the turn's last block while it
    /// streams, `turn_live` any block of a running turn. `under_work` puts
    /// prose right under the work it follows (MonoCode `underLine`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_block_with_parsed(
        &self,
        session: &SessionRow,
        ix: usize,
        live: bool,
        turn_live: bool,
        under_work: bool,
        parsed: Option<Arc<ParsedMarkdown>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let block = &session.blocks[ix];
        // A list stored before `tasks` blocks kept their items reads as text.
        let tasks = crate::app::task_list::items(block);
        if !tasks.is_empty() {
            let explanation = block
                .extra
                .get("taskList")
                .and_then(|meta| meta.get("explanation"))
                .and_then(|line| line.as_str())
                .map(str::trim)
                .filter(|line| !line.is_empty());
            return super::task_list::card(&tasks, explanation, turn_live, cx);
        }
        match block.role.as_str() {
            "user" => self.render_user_message(session, ix, cx),
            "system" => {
                if let Some(raw_gate) = block.extra.get(crate::bots::rooms::GATE_KEY)
                    && let Ok(gate) =
                        serde_json::from_value::<crate::bots::rooms::RoomGate>(raw_gate.clone())
                {
                    return self.render_room_gate_card(&session.id, &gate, cx);
                }
                notice(
                    turns::text(block),
                    self.seg_ctx(&session.id, ix, false, cx),
                    cx,
                )
            }
            _ => {
                let body = prose(
                    session,
                    ix,
                    live,
                    under_work,
                    parsed,
                    self.seg_ctx(&session.id, ix, !live, cx),
                    cx,
                );
                if let Some(header) = self.render_room_speaker_header(session, ix, cx) {
                    div().child(header).child(body).into_any_element()
                } else {
                    body
                }
            }
        }
    }

    /// One virtualized top-level markdown block of a settled multi-block prose
    /// message (`Row::ProseBlock`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_prose_part(
        &self,
        session: &SessionRow,
        turn: &TurnLayout,
        item: usize,
        ix: usize,
        part: usize,
        folded: bool,
        last_part: bool,
        after_line: bool,
        parsed: Arc<ParsedMarkdown>,
        cx: &Context<Self>,
    ) -> AnyElement {
        if folded {
            let fg = cx.theme().colors.fg;
            let id = SharedString::from(format!("{}-fold-{ix}-p{part}", session.id));
            let body = markdown_part(
                id,
                parsed,
                part,
                Tone::Fold,
                self.seg_ctx(&session.id, ix, false, cx),
                cx,
            );
            return div()
                .px_4()
                .child(
                    div()
                        .ml(px(7.0))
                        .pl(px(12.0))
                        .when(part == 0, |el| el.pt_1())
                        .when(last_part, |el| el.pb_2())
                        .border_l_1()
                        .border_color(muted(fg, 0.14))
                        .child(body),
                )
                .into_any_element();
        }
        let under_work = after_line
            || item > 0
                && matches!(
                    turn.items.get(item - 1),
                    Some(turns::Item::Activity(_) | turns::Item::Subagents(_))
                );
        let id = SharedString::from(format!("{}-{ix}-p{part}", session.id));
        let body = div()
            .px_4()
            .when(part == 0 && under_work, |el| el.pt_1())
            .when(part == 0 && !under_work, |el| el.pt_3())
            .when(last_part, |el| el.pb_1())
            .child(markdown_part(
                id,
                parsed,
                part,
                Tone::Answer,
                self.seg_ctx(&session.id, ix, true, cx),
                cx,
            ))
            .into_any_element();
        if part == 0
            && let Some(header) = self.render_room_speaker_header(session, ix, cx)
        {
            div().child(header).child(body).into_any_element()
        } else {
            body
        }
    }

    /// MonoCode's user bubble: right-aligned, clamped to four lines with
    /// Show more, and a row of actions that fades in on hover. A GitHub
    /// issue or pull request it links shows as a chip over the text
    /// (`user_link.rs`); a message of the link alone, as the chip only.
    fn render_user_message(
        &self,
        session: &SessionRow,
        ix: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let block = &session.blocks[ix];
        let text = turns::text(block).to_string();
        let colors = &cx.theme().colors;
        let key = block.id.clone();
        let clamps = approx_lines(&text) > CLAMP_LINES;
        // The current find match shows in full, its words painted.
        let query = self
            .find_query_for(&session.id, cx)
            .filter(|q| !q.trim().is_empty());
        let current = self
            .transcripts
            .get(&session.id)
            .is_some_and(|view| view.find_block == Some(ix));
        let expanded = self.transcript_ui.expanded_messages.contains(&key) || current;
        let chips = attachment_chips(block, cx);
        // MonoCode shows the note or handoff a turn was sent with as a card.
        let note = crate::ui::composer::cards::turn_cards(block, cx);
        let link = super::user_link::message_link(&text);
        let link_alone = link.as_ref().is_some_and(|(_, alone)| *alone);
        let link_chip = link
            .map(|(item, _)| self.work_item_chip(&session.id, &key, session.work_dir(), item, cx));
        // A pill only for one short line with nothing attached.
        let single_line = note.is_none()
            && chips.is_none()
            && link_chip.is_none()
            && !text.contains('\n')
            && text.chars().count() <= CHARS_PER_LINE;
        let show_text = !link_alone
            && (!text.is_empty() || (note.is_none() && chips.is_none() && link_chip.is_none()));
        let has_below_note = chips.is_some() || link_chip.is_some() || show_text;
        let has_below_chips = link_chip.is_some() || show_text;
        let group = SharedString::from(format!("user-msg-{key}"));
        let accent = crate::ui::appearance::user_accent(cx);
        // A Bot's reaction sits on the message it answers (MonoCode
        // `MonoReactionBadge`).
        let turn = self
            .transcripts
            .get(&session.id)
            .and_then(|view| view.turns.iter().find(|turn| turn.user == Some(ix)));
        let bot_chat = turn.is_some_and(|turn| turn.bot);
        let reaction = turn.and_then(|turn| turn.reaction.clone());
        let badge = reaction.map(|emoji| super::bot::reaction_badge(&emoji, cx));
        // In a Bot's chat a few emoji stand alone, like a reaction: no
        // bubble, time or actions.
        if bot_chat && chips.is_none() && note.is_none() && crate::bots::is_emoji_only(&text) {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .items_end()
                .pt_1p5()
                .pr_4()
                .pb_1()
                .pl(px(56.0))
                .child(
                    div()
                        .relative()
                        .text_size(px(60.0))
                        .line_height(px(60.0))
                        .child(text.trim().to_string())
                        .children(badge),
                )
                .into_any_element();
        }
        let bubble = div()
            .relative()
            .min_w_0()
            .max_w_full()
            .px_3()
            .py_2()
            .bg(muted(colors.fg, 0.1))
            // MonoCode `html.has-user-accent .user-message-bubble`.
            .when_some(accent, |el, accent| el.bg(accent.color.opacity(0.24)))
            .rounded(if single_line { px(18.0) } else { px(12.0) })
            .text_size(Text::Lg.px())
            .line_height(px(LINE_HEIGHT))
            .text_color(colors.fg)
            .children(note.map(|card| {
                div()
                    .min_w_0()
                    .max_w_full()
                    .when(has_below_note, |el| el.mb_2())
                    .child(card)
            }))
            .children(chips.map(|chips| {
                div()
                    .min_w_0()
                    .max_w_full()
                    .when(has_below_chips, |el| el.mb_2())
                    .child(chips)
            }))
            .children(link_chip.map(|chip| {
                div()
                    .flex()
                    .min_w_0()
                    .max_w_full()
                    .when(show_text, |el| el.mb_2())
                    .child(chip)
            }))
            .when(show_text, |el| {
                el.child(
                    div()
                        // Cut by height, not `line_clamp`: GPUI caches a line's
                        // wrapping without the line limit it was wrapped under,
                        // so the lines past the clamp stayed unwrapped once the
                        // message was shown in full.
                        .when(clamps && !expanded, |el| {
                            el.max_h(px(LINE_HEIGHT * CLAMP_LINES as f32))
                                .overflow_hidden()
                        })
                        .child(
                            PlainText::new(self.seg_ctx(&session.id, ix, true, cx), text.clone())
                                .marks(
                                    query
                                        .map(|query| {
                                            super::find::match_marks(&text, &query, current, cx)
                                        })
                                        .unwrap_or_default(),
                                ),
                        ),
                )
            })
            .when(clamps, |el| {
                el.child(self.show_more_toggle(&key, expanded, cx))
            })
            .children(badge);
        let draft = block.extra.get("draft").and_then(|d| d.as_bool()) == Some(true);
        // MonoCode `edit-last-turn-bubble`: the message being edited.
        let editing = self.editing_last_turn.as_deref() == Some(session.id.as_str())
            && crate::ui::composer::edit_last_turn::last_user_turn(&session.blocks) == Some(ix);
        let bubble = if draft {
            bubble
                .border_1()
                .border_dashed()
                .border_color(colors.fg.ink(Ink::Faint))
                .when_some(accent, |el, accent| {
                    el.bg(accent.color.opacity(0.08))
                        .border_color(accent.color.opacity(0.38))
                })
        } else if editing {
            bubble.border_1().border_dashed().border_color(
                accent
                    .map_or(colors.accent, |accent| accent.color)
                    .opacity(0.45),
            )
        } else {
            bubble
        };
        let row = div()
            .id(SharedString::from(format!("user-row-{key}")))
            .group(group.clone())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .pt_1p5()
            .pr_4()
            .pb_1()
            .pl(px(56.0))
            // Clamp to `min(100%, USER_BUBBLE_MAX_WIDTH)` so cards and
            // truncated rows stay inside narrow split panes.
            .child(
                div()
                    .w_full()
                    .max_w(px(USER_BUBBLE_MAX_WIDTH))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(bubble),
            )
            .child(if draft {
                self.draft_actions(session, ix, cx).into_any_element()
            } else {
                self.user_actions(session, ix, text, &group, cx)
                    .into_any_element()
            });
        // A Bot's chat has one agent to the reader, whatever runs it.
        match self.provider_divider(session, ix, cx).filter(|_| !bot_chat) {
            Some(divider) => div()
                .w_full()
                .min_w_0()
                .child(divider)
                .child(row)
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    /// A saved draft: "Draft", then Send or Remove (MonoCode drafts).
    fn draft_actions(
        &self,
        session: &SessionRow,
        ix: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let block_id = session.blocks[ix].id.clone();
        let (send_sid, send_bid) = (session.id.clone(), block_id.clone());
        let (drop_sid, drop_bid) = (session.id.clone(), block_id.clone());
        let button = |id: String, label: &'static str, primary: bool| {
            Button::new(SharedString::from(id), label)
                .size(ControlSize::Sm)
                .variant(if primary {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Subtle
                })
        };
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(Text::Sm.px())
                    .text_color(colors.fg.ink(Ink::Secondary))
                    .child(
                        Icon::new(IconName::CircleDashed)
                            .size(IconSize::Xs)
                            .color(colors.fg.ink(Ink::Secondary)),
                    )
                    .child("Draft"),
            )
            .child(
                button(format!("draft-send-{block_id}"), "Send", true).on_click(
                    cx.listener(move |this, _, _, cx| this.send_draft(&send_sid, &send_bid, cx)),
                ),
            )
            .child(
                button(format!("draft-remove-{block_id}"), "Remove", false).on_click(
                    cx.listener(move |this, _, _, cx| this.remove_draft(&drop_sid, &drop_bid, cx)),
                ),
            )
    }

    fn show_more_toggle(&self, key: &str, expanded: bool, cx: &Context<Self>) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let key = key.to_string();
        let hover = muted(colors.fg, 0.08);
        div()
            .id(SharedString::from(format!("show-more-{key}")))
            .mt_1()
            .px_1()
            .rounded(px(4.0))
            .text_size(Text::Base.px())
            .text_color(muted(colors.fg, 0.6))
            .cursor_pointer()
            .owns_press()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                let set = &mut this.transcript_ui.expanded_messages;
                if !set.remove(&key) {
                    set.insert(key.clone());
                }
                this.transcript_ui.reflow += 1;
                this.redraw_regions(
                    &[
                        crate::ui::region::Region::Chat,
                        crate::ui::region::Region::Bot,
                    ],
                    cx,
                );
            }))
            .child(if expanded { "Show less" } else { "Show more" })
    }

    /// Copy, edit (the last message, once settled), save note, time: hidden
    /// until the message is hovered.
    fn user_actions(
        &self,
        session: &SessionRow,
        ix: usize,
        text: String,
        group: &SharedString,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let block = &session.blocks[ix];
        // MonoCode `EditLastTurnButton`: only where the provider can rewind.
        let editing = self.editing_last_turn.as_deref() == Some(session.id.as_str());
        let editable = crate::ui::composer::edit_last_turn::last_user_turn(&session.blocks)
            == Some(ix)
            && (editing || self.can_edit_last_turn(&session.id));
        let edit_sid = session.id.clone();
        let note_text = text.clone();
        let time = block.started_at.and_then(clock_time);
        let colors = &cx.theme().colors;
        div()
            .flex()
            .items_center()
            .gap_0p5()
            .h(px(24.0))
            .opacity(0.0)
            .group_hover(group.clone(), |s| s.opacity(1.0))
            .child({
                let id = format!("{}-copy", block.id);
                let copied = self.transcript_ui.copied.contains(&id);
                copy_button(id, text, copied, cx)
            })
            .when(editable, |el| {
                el.child(toggle_action_button(
                    format!("{}-edit", block.id),
                    IconName::Pencil,
                    if editing {
                        "Cancel edit"
                    } else {
                        "Edit and resend"
                    },
                    editing,
                    cx,
                    move |this, cx| this.toggle_edit_last_turn(&edit_sid, cx),
                ))
            })
            .child(action_button(
                format!("{}-note", block.id),
                IconName::FilePlus,
                "Save as note",
                cx,
                move |this, cx| this.save_turn_to_note(&note_text, cx),
            ))
            .when_some(time, |el, time| {
                el.child(
                    div()
                        .pl_1()
                        .text_size(Text::Base.px())
                        .text_color(muted(colors.fg, 0.4))
                        .child(time),
                )
            })
    }

    /// MonoCode `TurnDuration`: copy and save the turn's text, then the time
    /// it finished. The clock itself lives on the fold line above.
    /// MonoCode `TurnMetricsBadge`: a chart icon whose hover card reads the
    /// turn's cache hit and output rate over its token counts.
    fn turn_metrics_badge(
        &self,
        session: &SessionRow,
        turn: &TurnLayout,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let metrics = session.blocks[turn.user?].extra.get("turnMetrics")?;
        let (headline, detail) =
            turns::turn_metrics_text(metrics, turn.duration_ms(&session.blocks))?;
        let colors = &cx.theme().colors;
        let hover = colors.fg.fill(Fill::Selected);
        Some(
            div()
                .id(SharedString::from(format!(
                    "turn-metrics-{}",
                    turn.id(&session.blocks)
                )))
                .flex_none()
                .ml(px(3.0))
                .p_1()
                .rounded(px(6.0))
                .hover(move |s| s.bg(hover))
                .tooltip(Tooltip::rich(move |_, cx| {
                    let colors = &cx.theme().colors;
                    div()
                        .child(
                            div()
                                .text_size(Text::Base.px())
                                .line_height(px(16.0))
                                .child(headline.clone()),
                        )
                        .when(!detail.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(Text::Sm.px())
                                    .line_height(px(16.0))
                                    .text_color(colors.tooltip_fg.opacity(0.5))
                                    .child(detail.clone()),
                            )
                        })
                        .into_any_element()
                }))
                .child(
                    Icon::new(IconName::ChartColumn)
                        .size(IconSize::Xs)
                        .color(muted(colors.fg, 0.4)),
                )
                .into_any_element(),
        )
    }

    /// MonoCode `HandoffButton`: hand the conversation so far to another
    /// installed agent, chosen from a menu at the pointer.
    fn handoff_button(
        &self,
        session: &SessionRow,
        turn: &TurnLayout,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let end = turn.range.end.checked_sub(1)?;
        if turn.live || !self.can_hand_off(session, turn.user) {
            return None;
        }
        let colors = &cx.theme().colors;
        let hover_bg = muted(colors.fg, 0.08);
        let (sid, user) = (session.id.clone(), turn.user);
        Some(
            div()
                .id(SharedString::from(format!(
                    "turn-handoff-{}",
                    turn.id(&session.blocks)
                )))
                .size(px(22.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .owns_press()
                .hover(move |s| s.bg(hover_bg))
                .tooltip(Tooltip::text("Handoff"))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    this.open_handoff_menu(&sid, user, end, event.position(), cx)
                }))
                .child(
                    crate::ui::icons::ExtraIcon::Replace
                        .icon()
                        .size(IconSize::Xs)
                        .color(muted(colors.fg, 0.4)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_turn_footer(
        &self,
        session: &SessionRow,
        turn: &TurnLayout,
        cx: &Context<Self>,
    ) -> AnyElement {
        let blocks = &session.blocks;
        let has_copy = turns::has_turn_copy_text(blocks, turn.range.clone());
        let finished = turn.finished_at(blocks).and_then(clock_time);
        let id = turn.id(blocks).to_string();
        let colors = &cx.theme().colors;
        let copy_session = session.id.clone();
        let copy_range = turn.range.clone();
        let note_session = session.id.clone();
        let note_range = turn.range.clone();
        div()
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2p5()
            .px_4()
            .pt_1()
            .pb_3()
            .text_size(Text::Lg.px())
            .text_color(muted(colors.fg, 0.4))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .map(|el| {
                        if !has_copy {
                            el.child(
                                Icon::new(IconName::Check)
                                    .size(IconSize::Xs)
                                    .color(muted(colors.fg, 0.4)),
                            )
                        } else {
                            let key = format!("turn-copy-{id}");
                            let copied = self.transcript_ui.copied.contains(&key);
                            el.child(copy_action_button(key, copied, cx, move |this| {
                                this.sessions
                                    .iter()
                                    .find(|s| s.id == copy_session)
                                    .map(|s| turns::turn_copy_text(&s.blocks, copy_range.clone()))
                            }))
                            .child(action_button(
                                format!("turn-note-{id}"),
                                IconName::FilePlus,
                                "Save as note",
                                cx,
                                move |this, cx| {
                                    if let Some(note_text) =
                                        this.sessions.iter().find(|s| s.id == note_session).map(
                                            |s| {
                                                turns::turn_copy_text(&s.blocks, note_range.clone())
                                            },
                                        )
                                    {
                                        this.save_turn_to_note(&note_text, cx);
                                    }
                                },
                            ))
                        }
                    })
                    // A Bot's turn keeps copy, save as note and the time
                    // (MonoCode `hideTurnMetrics`, and no handoff).
                    .when(!turn.bot, |el| {
                        el.children(self.handoff_button(session, turn, cx))
                            .children(self.turn_metrics_badge(session, turn, cx))
                    }),
            )
            .children(
                turn.range
                    .end
                    .checked_sub(1)
                    .and_then(|end| self.render_handoff_menu(&session.id, end, cx)),
            )
            .when_some(finished, |el, time| {
                el.child(dot(cx)).child(
                    div()
                        .flex_none()
                        .text_color(muted(colors.fg, 0.35))
                        .child(time),
                )
            })
            .into_any_element()
    }
}

/// The files a message was sent with, as small chips above the bubble.
/// MonoCode puts a sent message's files at the top of its bubble.
fn attachment_chips(block: &crate::db::Block, cx: &Context<BenCodeApp>) -> Option<AnyElement> {
    let files: Vec<ChipFile> = block
        .extra
        .get("attachments")?
        .as_array()?
        .iter()
        .filter_map(ChipFile::from_block_json)
        .collect();
    if files.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(files.iter().map(|file| attachment_chip(file, None, cx)))
            .into_any_element(),
    )
}

/// The agent's answer (MonoCode `.agent-markdown`: 14px on 24px lines).
fn prose(
    session: &SessionRow,
    ix: usize,
    live: bool,
    under_work: bool,
    parsed: Option<Arc<ParsedMarkdown>>,
    select: SegCtx,
    cx: &Context<BenCodeApp>,
) -> AnyElement {
    let block = &session.blocks[ix];
    let id = SharedString::from(format!("{}-{ix}", session.id));
    // How long the reply has been streaming, for a reveal that starts late.
    let arriving = live.then(|| {
        let since = block.started_at.map_or(0, |at| now_ms() - at);
        Duration::from_millis(since.max(0) as u64)
    });
    let rendered =
        match parsed.filter(|_| !live && crate::bots::bot_reaction(turns::text(block)).is_none()) {
            Some(parsed) => markdown_parsed(id, parsed, Tone::Answer, select, cx),
            None => markdown(id, turns::text(block), arriving, Tone::Answer, select, cx),
        };
    div()
        .px_4()
        .when(under_work, |el| el.pt_1())
        .when(!under_work, |el| el.pt_3())
        .pb_1()
        .child(rendered)
        .into_any_element()
}

/// A notice the reader must not miss, as plain muted text (MonoCode).
fn notice(text: &str, select: SegCtx, cx: &Context<BenCodeApp>) -> AnyElement {
    div()
        .px_4()
        .py_2()
        .text_size(Text::Lg.px())
        .text_color(muted(cx.theme().colors.fg, 0.5))
        .child(PlainText::new(select, text))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_messages_need_the_clamp() {
        assert!(approx_lines("short") <= CLAMP_LINES);
        assert!(approx_lines("a\nb\nc\nd\ne") > CLAMP_LINES);
        assert!(approx_lines(&"x".repeat(CHARS_PER_LINE * 5)) > CLAMP_LINES);
    }
}
