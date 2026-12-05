//! MonoCode `AutomationEditor`'s Settings page: triggers (time schedules
//! and Backlog / Jira / GitHub event triggers), instructions with model
//! and access, session, advanced.

use bencode_ui::buttons::{Button, ButtonVariant, IconButton, SegmentedControl, Toggles};
use bencode_ui::data_display::Badge;
use bencode_ui::forms::{Choice, Input, Select, TimePicker};
use bencode_ui::menus::{DropdownMenu, Menu, MenuItem};
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*,
};
use jiff::tz::TimeZone;
use serde_json::Value;

use super::format::{gmt_offset_at, next_run_preview};
use crate::app::automation_pauses::active_skip;
use crate::app::automations::{MAX_TRIGGERS, WorkingCopy, access_mode, grace_minutes};
use crate::app::{BenCodeApp, now_ms};
use crate::bots::triggers::Source;
use crate::db::{AutomationRow, DEFAULT_GRACE_MINUTES};
use crate::schedule::{
    self, EventTrigger, EventTriggerKind, POLL_INTERVAL_MINUTES, ScheduleKind, TimeTrigger, Trigger,
};
use crate::ui::app_callback::{app_callback, app_callback_with, on_value};
use crate::ui::region::Region;
use crate::ui::scale::px;
use crate::ui::settings_parts::{SettingsRow, panel, rule, section_title};
use crate::ui::sidebar_popovers::pretty_path;
use crate::ui::tokens::{Fill, Ink, Status, Text, Tone as _};

/// The width a row's control gets in an automation's settings panel.
const SELECT_WIDTH: f32 = 168.0;

/// MonoCode `GRACE_OPTIONS`.
const GRACE_OPTIONS: [(i64, &str); 5] = [
    (0, "Do not catch up"),
    (30, "30 minutes"),
    (120, "2 hours"),
    (720, "12 hours"),
    (1440, "24 hours"),
];
/// The Session folder select's value for no folder (a `Select` value
/// cannot be empty).
const NO_FOLDER: &str = "none";
/// Sentinel for "Any project" in Backlog / Jira trigger `Select`s.
const ANY_PROJECT: &str = "__any__";

/// MonoCode `TimeTriggerSentence`'s opening words. A kind this version
/// does not know reads as a weekly one, as its label does.
fn schedule_prefix(kind: Option<ScheduleKind>) -> &'static str {
    match kind {
        Some(ScheduleKind::Hourly) => "Every hour at",
        Some(ScheduleKind::Daily) => "Every day at",
        Some(ScheduleKind::Weekdays) => "Every weekday at",
        Some(ScheduleKind::Weekly) | None => "Every week on",
        Some(ScheduleKind::Monthly) => "Every month on the",
    }
}

/// The day toggles of a weekly trigger, Monday first.
const WEEK_ORDER: [i64; 7] = [1, 2, 3, 4, 5, 6, 0];

/// "GitHub · pull request opened" for a trigger BenCode cannot run.
fn event_trigger_label(trigger: &Trigger) -> String {
    let text = |key: &str| trigger.get(key).and_then(Value::as_str).unwrap_or("");
    let source = match text("kind") {
        "github" => "GitHub",
        "backlog" => "Backlog",
        "linear" => "Linear",
        "jira" => "Jira",
        "gitlab" => "GitLab",
        "azuredevops" => "Azure DevOps",
        other => other,
    };
    match text("event") {
        "" => source.to_string(),
        event => format!("{source} · {}", event.replace('_', " ")),
    }
}

fn poll_interval_label(minutes: u32) -> String {
    if minutes == 60 {
        "1h".to_string()
    } else if minutes.is_multiple_of(60) {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
}

impl BenCodeApp {
    pub(super) fn render_automation_settings(
        &self,
        draft: &AutomationRow,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_8()
            .child(self.render_automation_triggers(draft, cx))
            .child(self.render_automation_instructions(draft, cx))
            .child(self.render_automation_session(draft, cx))
            .child(self.render_automation_advanced(draft, cx))
            .into_any_element()
    }

    fn render_automation_triggers(
        &self,
        draft: &AutomationRow,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let (fg, muted) = (colors.fg, colors.fg_muted);
        let triggers = schedule::triggers_of(draft);
        let full = triggers.len() >= MAX_TRIGGERS;
        let none = triggers.is_empty();
        let rows: Vec<AnyElement> = triggers
            .iter()
            .enumerate()
            .map(|(ix, trigger)| self.render_automation_trigger(ix, trigger, &draft.id, cx))
            .collect();
        let add = ScheduleKind::ALL
            .into_iter()
            .fold(Menu::new(), |menu, kind| {
                let pick = app_callback(cx, move |this, cx| this.add_automation_trigger(kind, cx));
                menu.item(
                    MenuItem::new(kind.label())
                        .icon(IconName::Clock)
                        .disabled(full)
                        .on_click(pick),
                )
            })
            .separator();
        let add = EventTriggerKind::ALL.into_iter().fold(add, |menu, kind| {
            let pick = app_callback(cx, move |this, cx| {
                this.add_automation_event_trigger(kind, cx)
            });
            menu.item(
                MenuItem::new(kind.menu_label())
                    .icon(IconName::Zap)
                    .disabled(full)
                    .on_click(pick),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("Triggers", muted))
            .child(
                panel(fg)
                    .when(!none, |el| {
                        el.child(div().flex().flex_col().px_3().py(px(6.0)).children(rows))
                            .child(rule(fg))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .h(px(48.0))
                            .px_1()
                            .when(none, |el| {
                                el.pl_4()
                                    .child(Icon::new(IconName::Clock).size(IconSize::Sm).color(muted))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(Text::Base.px())
                                            .text_color(muted)
                                            .child("No trigger yet: it runs only when started by hand."),
                                    )
                            })
                            .child(
                                DropdownMenu::new("automation-add-trigger", "Add Trigger", add)
                                    .icon(IconName::Plus)
                                    .variant(ButtonVariant::Ghost),
                            ),
                    ),
            )
    }

    /// MonoCode `TriggerRow`.
    fn render_automation_trigger(
        &self,
        ix: usize,
        trigger: &Trigger,
        draft_id: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let (fg, muted) = (colors.fg, colors.fg_muted);
        let sentence = div()
            .flex()
            .flex_wrap()
            .flex_1()
            .items_center()
            .gap_x(px(6.0))
            .gap_y(px(4.0))
            .min_w_0()
            .text_size(Text::Md.px())
            .text_color(fg.ink(Ink::Body));
        let (icon, body) = if let Some(time) = schedule::time_trigger(trigger) {
            (
                IconName::Clock,
                self.render_time_sentence(sentence, ix, &time, cx)
                    .into_any_element(),
            )
        } else if let Some(event) = schedule::event_trigger(trigger) {
            (
                IconName::Zap,
                self.render_event_sentence(sentence, ix, &event, draft_id, cx)
                    .into_any_element(),
            )
        } else {
            (
                IconName::Zap,
                sentence
                    .child(event_trigger_label(trigger))
                    .child(
                        div()
                            .text_color(fg.ink(Ink::Faint))
                            .child("Event triggers for this source do not run in BenCode"),
                    )
                    .into_any_element(),
            )
        };
        div()
            .group("automation-trigger")
            .flex()
            .items_center()
            .gap(px(10.0))
            .min_h(px(40.0))
            .py_1()
            .child(Icon::new(icon).size(IconSize::Sm).color(muted))
            .child(body)
            .child(
                div()
                    .id(("automation-trigger-remove", ix))
                    .flex_none()
                    .invisible()
                    .group_hover("automation-trigger", |style| style.visible())
                    .child(
                        IconButton::new(("automation-trigger-remove-button", ix), IconName::X)
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .tooltip("Remove trigger")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_automation_trigger(ix, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Event trigger sentence: source/event, target project or repo, optional
    /// label filter, poll interval, and connection/validation note if any.
    fn render_event_sentence(
        &self,
        sentence: Div,
        ix: usize,
        event: &EventTrigger,
        draft_id: &str,
        cx: &Context<Self>,
    ) -> Div {
        let colors = &cx.theme().colors;
        let (fg, danger) = (colors.fg, colors.danger);
        let amber = Status::Attention.color(fg);
        let tid = if event.id.is_empty() {
            format!("ev-{ix}")
        } else {
            event.id.clone()
        };
        let validation = event.validation_error();
        let target_control: AnyElement = match event.kind.source() {
            Source::Backlog => {
                if let Some(Ok(projects)) = &self.backlog.projects
                    && !projects.is_empty()
                {
                    let mut choices = vec![Choice::new(ANY_PROJECT, "Any project")];
                    for project in projects {
                        choices.push(Choice::new(
                            project.key.clone(),
                            format!("{} — {}", project.key, project.name),
                        ));
                    }
                    if !event.target.is_empty() && !projects.iter().any(|p| p.key == event.target) {
                        choices.push(Choice::new(event.target.clone(), event.target.clone()));
                    }
                    let selected = if event.target.is_empty() {
                        ANY_PROJECT.to_string()
                    } else {
                        event.target.clone()
                    };
                    div()
                        .flex_none()
                        .w(px(164.0))
                        .child(
                            Select::new(("automation-event-project", ix), choices)
                                .label("Backlog project")
                                .size(ControlSize::Sm)
                                .selected(selected)
                                .on_change(on_value(cx, move |this, value, cx| {
                                    let project = if value == ANY_PROJECT { "" } else { value };
                                    this.set_automation_trigger(
                                        ix,
                                        "project",
                                        Value::from(project),
                                        cx,
                                    );
                                })),
                        )
                        .into_any_element()
                } else {
                    self.render_event_text_input(&tid, "project", 156.0, validation.is_some())
                }
            }
            Source::Jira => {
                if let Some(Ok(projects)) = &self.jira.projects
                    && !projects.is_empty()
                {
                    let mut choices = vec![Choice::new(ANY_PROJECT, "Any project")];
                    for project in projects {
                        choices.push(Choice::new(
                            project.key.clone(),
                            format!("{} — {}", project.key, project.name),
                        ));
                    }
                    if !event.target.is_empty() && !projects.iter().any(|p| p.key == event.target) {
                        choices.push(Choice::new(event.target.clone(), event.target.clone()));
                    }
                    let selected = if event.target.is_empty() {
                        ANY_PROJECT.to_string()
                    } else {
                        event.target.clone()
                    };
                    div()
                        .flex_none()
                        .w(px(164.0))
                        .child(
                            Select::new(("automation-event-project", ix), choices)
                                .label("Jira project")
                                .size(ControlSize::Sm)
                                .selected(selected)
                                .on_change(on_value(cx, move |this, value, cx| {
                                    let project = if value == ANY_PROJECT { "" } else { value };
                                    this.set_automation_trigger(
                                        ix,
                                        "project",
                                        Value::from(project),
                                        cx,
                                    );
                                })),
                        )
                        .into_any_element()
                } else {
                    self.render_event_text_input(&tid, "project", 156.0, validation.is_some())
                }
            }
            Source::GitHub => {
                self.render_event_text_input(&tid, "repo", 176.0, validation.is_some())
            }
        };

        let mut intervals: Vec<Choice> = POLL_INTERVAL_MINUTES
            .into_iter()
            .map(|m| Choice::new(m.to_string(), poll_interval_label(m)))
            .collect();
        if !POLL_INTERVAL_MINUTES.contains(&event.every_minutes) {
            intervals.insert(
                0,
                Choice::new(
                    event.every_minutes.to_string(),
                    poll_interval_label(event.every_minutes),
                ),
            );
        }
        let interval = div().flex_none().w(px(74.0)).child(
            Select::new(("automation-event-interval", ix), intervals)
                .label("Poll interval")
                .size(ControlSize::Sm)
                .selected(event.every_minutes.to_string())
                .on_change(on_value(cx, move |this, value, cx| {
                    let minutes = value.parse::<u64>().unwrap_or(5);
                    this.set_automation_trigger(ix, "everyMinutes", Value::from(minutes), cx);
                })),
        );

        let actor_picker = event.kind.supports_actor_picker().then(|| {
            let selected = if event.accept_anyone() {
                "anyone"
            } else {
                "me"
            };
            div().flex_none().w(px(108.0)).child(
                Select::new(
                    ("automation-event-actor", ix),
                    vec![
                        Choice::new("me", "Only me"),
                        Choice::new("anyone", "Anyone"),
                    ],
                )
                .label("Author")
                .size(ControlSize::Sm)
                .selected(selected)
                .on_change(on_value(cx, move |this, value, cx| {
                    this.set_automation_trigger(ix, "actor", Value::from(value), cx);
                })),
            )
        });

        let row = sentence
            .child(event.kind.sentence_prefix())
            .child(div().text_color(fg.ink(Ink::Muted)).child("in"))
            .child(target_control)
            .when_some(actor_picker, |el, picker| {
                el.child(div().text_color(fg.ink(Ink::Muted)).child("by"))
                    .child(picker)
            })
            .when(event.kind.supports_label(), |el| {
                el.child(div().text_color(fg.ink(Ink::Muted)).child("label"))
                    .child(self.render_event_text_input(&tid, "label", 112.0, false))
            })
            .child(div().text_color(fg.ink(Ink::Muted)).child("every"))
            .child(interval);

        let note: Option<(gpui::Hsla, String)> = if let Some(err) = validation {
            Some((danger, err.to_string()))
        } else if event.kind.source() == Source::Backlog
            && self.backlog.loaded
            && self.backlog.account.is_none()
        {
            Some((
                amber,
                "Connect Backlog in Settings › Integrations to watch it.".to_string(),
            ))
        } else if event.kind.source() == Source::Jira
            && self.jira.loaded
            && self.jira.account.is_none()
        {
            Some((
                amber,
                "Connect Jira in Settings › Integrations to watch it.".to_string(),
            ))
        } else if !draft_id.is_empty()
            && let Some(err) = self.automations.trigger_poller.error(draft_id, &tid)
        {
            Some((amber, err.to_string()))
        } else if event.kind.supports_actor_picker() && event.accept_anyone() {
            Some((
                amber,
                "Anyone opening a PR in this repo will run this automation.".to_string(),
            ))
        } else {
            None
        };

        div()
            .flex_1()
            .min_w_0()
            .child(row)
            .when_some(note, |el, (tone, text)| {
                el.child(
                    div()
                        .mt(px(4.0))
                        .text_size(Text::Sm.px())
                        .text_color(tone)
                        .child(text),
                )
            })
    }

    fn render_event_text_input(
        &self,
        trigger_id: &str,
        field: &str,
        width: f32,
        invalid: bool,
    ) -> AnyElement {
        let key = format!("{trigger_id}:{field}");
        match self.automations.trigger_inputs.get(&key) {
            Some((entity, _)) => div()
                .flex_none()
                .w(px(width))
                .child(Input::new(entity).size(ControlSize::Sm).invalid(invalid))
                .into_any_element(),
            None => div().flex_none().w(px(width)).into_any_element(),
        }
    }

    /// MonoCode `TimeTriggerSentence`: "Every week on [Mon … Sun] at
    /// [09:00] GMT+7  Next run …"; "Every month on the [15th] at [09:00]".
    fn render_time_sentence(
        &self,
        sentence: Div,
        ix: usize,
        time: &TimeTrigger,
        cx: &Context<Self>,
    ) -> Div {
        let fg = cx.theme().colors.fg;
        let tz = TimeZone::system();
        let now = now_ms();
        // As the header reads it: past a skip and Pause all; none while
        // the automation is off.
        let skipped = self
            .edited_automation()
            .and_then(|auto| active_skip(auto, now));
        let enabled = self.automations.draft.as_ref().is_some_and(|d| d.enabled);
        let next = enabled
            .then(|| {
                schedule::trigger_next_run(time, now, skipped, self.automations_paused_until(), &tz)
            })
            .flatten();
        let weekly = matches!(time.kind, Some(ScheduleKind::Weekly) | None);
        let monthly = time.kind == Some(ScheduleKind::Monthly);
        let hourly = time.kind == Some(ScheduleKind::Hourly);
        let at = schedule::parse_time(&time.time)
            .and_then(|(hour, minute)| jiff::civil::Time::new(hour, minute, 0, 0).ok())
            .unwrap_or_else(|| jiff::civil::time(9, 0, 0, 0));
        sentence
            .child(schedule_prefix(time.kind))
            .when(weekly, |el| {
                let days = time.days_of_week.clone();
                let toggles = WEEK_ORDER.into_iter().fold(
                    Toggles::new(("automation-trigger-days", ix)).size(ControlSize::Sm),
                    |toggles, day| {
                        let on = days.contains(&day);
                        toggles.option(day.to_string(), schedule::short_weekday(day), on)
                    },
                );
                let toggle = on_value(cx, move |this, day, cx| {
                    let day = day.parse::<i64>().unwrap_or(1);
                    this.toggle_automation_weekday(ix, day, cx);
                });
                el.child(toggles.on_toggle(move |day, _, window, cx| toggle(day, window, cx)))
                    .child("at")
            })
            .when(monthly, |el| {
                let days = (1..=31).map(|day| Choice::new(day.to_string(), schedule::ordinal(day)));
                el.child(
                    div().flex_none().w(px(84.0)).child(
                        Select::new(("automation-trigger-month-day", ix), days)
                            .label("Day of the month")
                            .size(ControlSize::Sm)
                            .selected(time.day_of_month.to_string())
                            .on_change(on_value(cx, move |this, day, cx| {
                                let day = day.parse::<i64>().unwrap_or(1).clamp(1, 31);
                                this.set_automation_trigger(ix, "dayOfMonth", Value::from(day), cx)
                            })),
                    ),
                )
                .child("at")
            })
            .map(|el| {
                if hourly {
                    let minute = jiff::civil::Time::new(0, time.minute.clamp(0, 59) as i8, 0, 0)
                        .unwrap_or_default();
                    el.child(
                        TimePicker::new(("automation-trigger-minute", ix), minute)
                            .size(ControlSize::Sm)
                            .minutes_only()
                            .on_change(app_callback_with(
                                cx,
                                move |this, at: jiff::civil::Time, cx| {
                                    let minute = i64::from(at.minute());
                                    this.set_automation_trigger(
                                        ix,
                                        "minute",
                                        Value::from(minute),
                                        cx,
                                    )
                                },
                            )),
                    )
                } else {
                    el.child(
                        TimePicker::new(("automation-trigger-time", ix), at)
                            .size(ControlSize::Sm)
                            .on_change(app_callback_with(
                                cx,
                                move |this, at: jiff::civil::Time, cx| {
                                    let text = at.strftime("%H:%M").to_string();
                                    this.set_automation_trigger(ix, "time", Value::from(text), cx)
                                },
                            )),
                    )
                }
            })
            .child(
                div()
                    .text_color(fg.ink(Ink::Muted))
                    .child(gmt_offset_at(next.unwrap_or(now), &tz)),
            )
            .when_some(next, |el, at| {
                el.child(
                    div()
                        .ml_1()
                        .text_color(fg.ink(Ink::Faint))
                        .child(next_run_preview(at, &tz)),
                )
            })
    }

    fn render_automation_instructions(
        &self,
        draft: &AutomationRow,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let (fg, muted) = (colors.fg, colors.fg_muted);
        let selected_room_id = draft.room_id.as_deref().filter(|id| !id.trim().is_empty());
        let is_room_mode = selected_room_id.is_some();
        let default_room_id = self.settings.bot_rooms.first().map(|r| r.id.clone());

        let target_toggle = SegmentedControl::new(
            "automation-target-mode",
            if is_room_mode { "room" } else { "single" },
        )
        .size(ControlSize::Sm)
        .segment("single", "Single agent", None)
        .segment("room", "Bot Room", None)
        .on_change(
            cx.listener(move |this, mode: &gpui::SharedString, window, cx| {
                if mode.as_ref() == "room" {
                    if let Some(id) = default_room_id.clone() {
                        this.set_automation_room(Some(id), cx);
                    } else {
                        // No rooms yet — open the New Room dialog directly.
                        this.open_new_room_editor(window, cx);
                    }
                } else {
                    this.set_automation_room(None, cx);
                }
            }),
        );

        let controls_row = if let Some(room_id) = selected_room_id {
            let room_choices: Vec<Choice> = self
                .settings
                .bot_rooms
                .iter()
                .map(|r| {
                    let count = r.members.len();
                    Choice::new(r.id.clone(), r.display_name().to_string())
                        .note(format!("{count} bots · {} turns", r.clamped_budget()))
                })
                .collect();
            let room = self.room_by_id(room_id);
            let budget = draft.room_turn_budget.unwrap_or_else(|| {
                room.map_or(crate::bots::rooms::DEFAULT_TURN_BUDGET, |r| {
                    r.clamped_budget()
                })
            });
            let lock_on = room.is_some_and(|r| r.require_gate_before_external);
            let avatars =
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .children(room.into_iter().flat_map(|r| {
                        r.members.iter().filter_map(|m| {
                            let bot = self.bot(&m.bot_id)?;
                            Some(crate::ui::figure::figure_still(
                                bot.figure(),
                                14.0,
                                self.bot_color(bot),
                            ))
                        })
                    }));

            div()
                .flex()
                .flex_col()
                .gap_2()
                .px_2()
                .pb_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(target_toggle)
                        .child(
                            div().w(px(190.0)).child(
                                Select::new("automation-room-select", room_choices)
                                    .label("Bot Room")
                                    .size(ControlSize::Sm)
                                    .placeholder("Choose a room…")
                                    .disabled(self.settings.bot_rooms.is_empty())
                                    .selected(room_id.to_string())
                                    .on_change(on_value(cx, |this, val, cx| {
                                        this.set_automation_room(Some(val.to_string()), cx);
                                    })),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    IconButton::new("auto-room-budget-dec", IconName::Minus)
                                        .size(ControlSize::Sm)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(budget <= crate::bots::rooms::MIN_TURN_BUDGET)
                                        .tooltip("Decrease turn budget")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.step_automation_room_budget(-1, cx)
                                        })),
                                )
                                .child(
                                    div()
                                        .text_size(Text::Sm.px())
                                        .text_color(fg.ink(Ink::Secondary))
                                        .child(format!("{budget} turns")),
                                )
                                .child(
                                    IconButton::new("auto-room-budget-inc", IconName::Plus)
                                        .size(ControlSize::Sm)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(budget >= crate::bots::rooms::MAX_TURN_BUDGET)
                                        .tooltip("Increase turn budget")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.step_automation_room_budget(1, cx)
                                        })),
                                ),
                        )
                        .child(self.render_automation_access(access_mode(draft), cx))
                        .child(
                            Button::new("auto-room-new", "New room")
                                .size(ControlSize::Sm)
                                .variant(ButtonVariant::Ghost)
                                .icon(IconName::Plus)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_new_room_editor(window, cx)
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_1()
                        .child(avatars)
                        .when_some(room, |el, r| {
                            let chain: String = r
                                .members
                                .iter()
                                .map(|m| {
                                    format!(
                                        "@{}",
                                        crate::bots::rooms::bot_label(
                                            &m.bot_id,
                                            &self.settings.bots
                                        )
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(" · ");
                            el.child(
                                div()
                                    .text_size(Text::Sm.px())
                                    .text_color(fg.ink(Ink::Muted))
                                    .truncate()
                                    .child(chain),
                            )
                        })
                        .when(lock_on, |el| {
                            el.child(Badge::new("MCP Read-Only until gate"))
                        }),
                )
        } else {
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1p5()
                .px_2()
                .pb_2()
                .child(target_toggle)
                .child(self.render_automation_model(&draft.harness, &draft.model, cx))
                .child(self.render_automation_access(access_mode(draft), cx))
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("Instructions", muted))
            .child(
                panel(fg)
                    .bg(fg.fill(Fill::Faint))
                    .child(
                        div()
                            .px_3()
                            .pt_3()
                            .pb_2()
                            .text_size(Text::Md.px())
                            .text_color(fg)
                            .child(self.automations.prompt_input.clone()),
                    )
                    .child(controls_row),
            )
            .child(
                div()
                    .px_1()
                    .text_size(Text::Sm.px())
                    .text_color(fg.ink(Ink::Faint))
                    .child(if is_room_mode {
                        "Runs start in a shared worktree; bots hand off with `room.mention` and pause at `room.gate`."
                    } else {
                        "Skills work here: start a line with /skill-name."
                    }),
            )
    }

    fn render_automation_session(
        &self,
        draft: &AutomationRow,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let (fg, muted) = (colors.fg, colors.fg_muted);
        let copy = WorkingCopy::of(draft);
        let reuse = draft.reuse_session == Some(true);
        let folder = draft.session_folder_id.clone().unwrap_or_default();
        let folders = self
            .session_folders
            .get(&draft.cwd)
            .map_or(&[][..], Vec::as_slice);
        let mut folder_choices = vec![Choice::new(NO_FOLDER, "None")];
        folder_choices.extend(
            folders
                .iter()
                .map(|f| Choice::new(f.id.clone(), f.name.clone())),
        );
        if !folder.is_empty() && !folders.iter().any(|f| f.id == folder) {
            folder_choices.push(Choice::new(folder.clone(), "Removed folder"));
        }
        // MonoCode `SearchableProjectPicker`: the project runs happen in.
        let mut paths = self.worktree_project_choices();
        if !draft.cwd.is_empty() && !paths.contains(&draft.cwd) {
            paths.insert(0, draft.cwd.clone());
        }
        // bencode-ui's `Select` takes an empty list only disabled.
        let no_projects = paths.is_empty();
        let projects = paths.into_iter().map(|path| {
            Choice::new(path.clone(), self.rail_project_label(&path))
                .icon(IconName::Folder)
                .note(pretty_path(&path))
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("Session", muted))
            .child(
                panel(fg)
                    .child(
                        SettingsRow::new("Project")
                            .description("Where runs happen")
                            .control_fill(SELECT_WIDTH)
                            .control(
                                Select::new("automation-project", projects)
                                    .label("Project")
                                    .size(ControlSize::Sm)
                                    .placeholder("Choose a project…")
                                    .disabled(no_projects)
                                    .selected(draft.cwd.clone())
                                    .on_change(on_value(cx, |this, path, cx| {
                                        let path = path.to_string();
                                        // Folders belong to a project.
                                        this.edit_automation(cx, |draft| {
                                            draft.cwd = path;
                                            draft.session_folder_id = Some(String::new());
                                        });
                                    })),
                            ),
                    )
                    .child(rule(fg))
                    .child(
                        SettingsRow::new("Working copy")
                            .description("This repo, or a fresh worktree")
                            .control_fill(SELECT_WIDTH)
                            .control(
                                Select::new(
                                    "automation-working-copy",
                                    WorkingCopy::ALL
                                        .map(|copy| Choice::new(copy.id(), copy.label())),
                                )
                                .label("Working copy")
                                .size(ControlSize::Sm)
                                .selected(copy.id())
                                .on_change(on_value(
                                    cx,
                                    |this, mode, cx| {
                                        let mode = mode.to_string();
                                        this.edit_automation(cx, |draft| {
                                            // A fresh worktree has no earlier chat to continue.
                                            if mode == WorkingCopy::Worktree.id() {
                                                draft.reuse_session = Some(false);
                                            }
                                            draft.workspace_mode = Some(mode);
                                        });
                                    },
                                )),
                            ),
                    )
                    .child(rule(fg))
                    .child(
                        SettingsRow::new("Conversation")
                            .description("New chat, or continue the last run")
                            .control_fill(SELECT_WIDTH)
                            .control(
                                Select::new(
                                    "automation-conversation",
                                    [
                                        Choice::new("fresh", "Start fresh"),
                                        Choice::new("reuse", "Continue last"),
                                    ],
                                )
                                .label("Conversation")
                                .size(ControlSize::Sm)
                                .disabled(copy == WorkingCopy::Worktree)
                                .selected(if reuse { "reuse" } else { "fresh" })
                                .on_change(on_value(
                                    cx,
                                    |this, value, cx| {
                                        let reuse = value == "reuse";
                                        this.edit_automation(cx, |draft| {
                                            draft.reuse_session = Some(reuse)
                                        });
                                    },
                                )),
                            ),
                    )
                    .child(rule(fg))
                    .child(
                        SettingsRow::new("Session folder")
                            .description("Where runs appear in the sidebar")
                            .control_fill(SELECT_WIDTH)
                            .control(
                                Select::new("automation-folder", folder_choices)
                                    .label("Session folder")
                                    .size(ControlSize::Sm)
                                    .selected(if folder.is_empty() {
                                        NO_FOLDER.to_string()
                                    } else {
                                        folder
                                    })
                                    .on_change(on_value(cx, |this, value, cx| {
                                        let id = Some(value)
                                            .filter(|id| *id != NO_FOLDER)
                                            .unwrap_or("")
                                            .to_string();
                                        this.edit_automation(cx, |draft| {
                                            draft.session_folder_id = Some(id)
                                        });
                                    })),
                            ),
                    ),
            )
    }

    /// MonoCode's `<details>`: the catch-up window for missed runs.
    fn render_automation_advanced(
        &self,
        draft: &AutomationRow,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let fg = cx.theme().colors.fg;
        let open = self.automations.advanced_open;
        let grace = grace_minutes(draft);
        let options = GRACE_OPTIONS
            .into_iter()
            .map(|(minutes, label)| Choice::new(minutes.to_string(), label))
            .chain(
                (!GRACE_OPTIONS.iter().any(|(minutes, _)| *minutes == grace))
                    .then(|| Choice::new(grace.to_string(), format!("{grace} minutes"))),
            );
        panel(fg)
            .child(
                div()
                    .id("automation-advanced")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .min_h(px(56.0))
                    .px_4()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.automations.advanced_open = !this.automations.advanced_open;
                        this.redraw_regions(&[Region::Surface], cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(Text::Md.px())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg.ink(Ink::Strong))
                                    .child("Advanced"),
                            )
                            .child(
                                div()
                                    .text_size(Text::Sm.px())
                                    .text_color(fg.ink(Ink::Muted))
                                    .child("Catch-up window for missed runs"),
                            ),
                    )
                    .child(
                        Icon::new(if open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(IconSize::Sm)
                        .color(fg.ink(Ink::Muted)),
                    ),
            )
            .when(open, |el| {
                el.child(rule(fg)).child(
                    SettingsRow::new("Missed-run grace")
                        .description("Catch up if a scheduled run was missed")
                        .control_fill(SELECT_WIDTH)
                        .control(
                            Select::new("automation-grace", options)
                                .label("Missed-run grace")
                                .size(ControlSize::Sm)
                                .selected(grace.to_string())
                                .on_change(on_value(cx, |this, value, cx| {
                                    let minutes =
                                        value.parse::<i64>().unwrap_or(DEFAULT_GRACE_MINUTES);
                                    this.edit_automation(cx, |draft| {
                                        draft.missed_run_grace_minutes = Some(minutes)
                                    });
                                })),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_triggers_read_as_source_and_event() {
        let trigger = serde_json::json!({"kind": "github", "event": "pull_request_opened"});
        assert_eq!(
            event_trigger_label(trigger.as_object().unwrap()),
            "GitHub · pull request opened"
        );
        let bare = serde_json::json!({"kind": "linear"});
        assert_eq!(event_trigger_label(bare.as_object().unwrap()), "Linear");
    }
}
