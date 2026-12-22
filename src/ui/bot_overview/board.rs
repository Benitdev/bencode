//! The Overview's Board tab (BenCode's own; MonoCode lists Sessions): the
//! Bot's tasks under To do, Running, Review and Done, then the sessions
//! it started off the board. A task in To do is labelled Blocked (by the
//! tasks it waits on) or Ready, and a Ready one starts from here. A task
//! with a session opens it; Start, Mark done, Reopen and Remove show on
//! hover. Done is folded until opened. A task held by a decision gate, or
//! whose session asked its Bot a question, shows it under the row with its
//! choices as buttons; a gate keeps a task from starting, so it is labelled
//! Decision rather than Ready until it is resolved.

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::data_display::{Badge, Tone as BadgeTone};
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::*,
};

use super::empty_state;
use crate::app::BenCodeApp;
use crate::app::bot_overview::OverviewTab;
use crate::app::bot_sessions::{LaunchedState, SpawnedSession};
use crate::bots::Bot;
use crate::bots::board::{self, Column, Readiness, Task};
use crate::ui::HarnessIcon;
use crate::ui::rows::{ListRow, row_button};
use crate::ui::scale::px;
use crate::ui::tokens::Status;
use crate::ui::tokens::{Ink, Text, Tone as _};

/// A column's title and count; Done's folds the column.
fn column_title(title: &str, count: usize, fg: Hsla) -> gpui::Div {
    gpui::component::h_flex()
        .gap_1()
        .px_2()
        .pb(px(6.0))
        .text_size(Text::Sm.px())
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg.ink(Ink::Muted))
        .child(title.to_uppercase())
        .child(
            div()
                .text_color(fg.ink(Ink::Faint))
                .child(count.to_string()),
        )
}

impl BenCodeApp {
    pub(super) fn render_bot_board(&self, bot: &Bot, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let tasks = self.bots.overview.board.as_deref().unwrap_or(&[]);
        let others = self.off_board_launches(bot, tasks);
        if tasks.is_empty() && others.is_empty() {
            return empty_state(
                OverviewTab::Board,
                format!(
                    "Give {} something bigger, like a feature or a release. It splits the work into tasks here and runs each in a session of its own.",
                    bot.display_name()
                ),
                fg,
            );
        }
        let state = |id: &str| self.launched_state(id);
        let mut sections: Vec<AnyElement> = Vec::new();
        if let Some(error) = &self.bots.overview.board_error {
            sections.push(
                div()
                    .px_2()
                    .pb_2()
                    .child(gpui::component::alert::Alert::error(
                        "bot-board-error",
                        error.clone(),
                    ))
                    .into_any_element(),
            );
        }
        for column in Column::ALL {
            let list = board::in_column(tasks, column, state);
            if list.is_empty() {
                continue;
            }
            let title = column_title(column.label(), list.len(), fg);
            let body = if column == Column::Done {
                let open = self.bots.overview.done_open;
                let header = title
                    .id("bot-board-done")
                    .aria_expanded(open)
                    .cursor_pointer()
                    .rounded(px(6.0))
                    .hover(move |s| s.text_color(fg.ink(Ink::Body)))
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(IconSize::Xs)
                        .color(fg.ink(Ink::Faint)),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_board_done(cx)));
                gpui::component::collapsible::Collapsible::new()
                    .open(open)
                    .child(header)
                    .when(open, |el| {
                        el.content(
                            div().children(
                                list.iter()
                                    .map(|task| self.render_task(task, tasks, column, cx)),
                            ),
                        )
                    })
                    .into_any_element()
            } else {
                div()
                    .child(title)
                    .children(
                        list.iter()
                            .map(|task| self.render_task(task, tasks, column, cx)),
                    )
                    .into_any_element()
            };
            sections.push(body);
        }
        if !others.is_empty() {
            sections.push(
                div()
                    .child(column_title("Other sessions", others.len(), fg))
                    .children(
                        others
                            .into_iter()
                            .rev()
                            .map(|launch| self.render_launch(launch, cx)),
                    )
                    .into_any_element(),
            );
        }
        div()
            .children(
                sections
                    .into_iter()
                    .enumerate()
                    .map(|(i, section)| div().when(i > 0, |el| el.mt_4()).child(section)),
            )
            .into_any_element()
    }

    /// The sessions it started that no task names.
    fn off_board_launches(&self, bot: &Bot, tasks: &[Task]) -> Vec<SpawnedSession> {
        self.bot_launches(bot)
            .into_iter()
            .filter(|launch| {
                !tasks
                    .iter()
                    .any(|t| t.session_id.as_deref() == Some(&launch.session_id))
            })
            .collect()
    }

    /// The line under a task: its project, then its model and where its
    /// session is, or what a task not started waits on.
    fn task_line(&self, task: &Task, readiness: Option<&Readiness>, column: Column) -> String {
        let session = task
            .session_id
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|s| s.id == id));
        let status = match (column, readiness) {
            (Column::Todo, _) if task.session_id.is_some() => "Draft".to_string(),
            (Column::Todo, Some(Readiness::Blocked(by))) => {
                let names: Vec<String> = by.iter().map(|t| format!("“{}”", t.title)).collect();
                let then = match (task.auto_start, task.open_gate().is_some()) {
                    (true, true) => ", then starts once decided",
                    (true, false) => ", then starts",
                    (false, _) => "",
                };
                format!("Waiting on {}{then}", names.join(", "))
            }
            (Column::Todo, _) => "Not started".to_string(),
            (Column::Done, _) => task
                .done_at
                .map(|at| {
                    format!(
                        "Done {}",
                        crate::app::session_list::format_relative(at, crate::app::now_ms())
                    )
                })
                .unwrap_or_default(),
            _ => task
                .session_id
                .as_deref()
                .and_then(|id| self.launched_state(id))
                .map(|state| state.label().to_string())
                .unwrap_or_default(),
        };
        let model = session
            .map(|s| crate::harness::catalog::display_label(&s.harness, &s.model))
            .unwrap_or_default();
        [self.rail_project_label(&task.project), model, status]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn render_task(
        &self,
        task: &Task,
        tasks: &[Task],
        column: Column,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fg = cx.theme().colors.fg;
        // Only a task that has not started waits on others.
        let readiness = (column == Column::Todo && task.session_id.is_none())
            .then(|| board::readiness(task, tasks));
        let session = task
            .session_id
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|s| s.id == id));
        let state = task
            .session_id
            .as_deref()
            .and_then(|id| self.launched_state(id));
        let tile = match (column, session) {
            (Column::Running, _) => {
                let color = state.map_or(Status::Working, Status::from).color(fg);
                crate::ui::marks::mark(
                    move |cx| {
                        div()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(color)
                            .opacity(crate::ui::spinner::pulse(cx))
                            .into_any_element()
                    },
                    cx,
                )
            }
            (Column::Done, _) => Icon::new(IconName::CircleCheck)
                .size(IconSize::Sm)
                .color(fg.ink(Ink::Faint))
                .into_any_element(),
            _ if task.open_gate().is_some() => Icon::new(IconName::Pause)
                .size(IconSize::Sm)
                .color(Status::Attention.color(fg))
                .into_any_element(),
            (Column::Review, _) if state == Some(LaunchedState::Failed) => {
                Icon::new(IconName::CircleAlert)
                    .size(IconSize::Sm)
                    .color(Status::Failed.color(fg))
                    .into_any_element()
            }
            (_, Some(session)) => HarnessIcon::new(&session.harness)
                .size(px(14.0))
                .into_any_element(),
            (_, None) => Icon::new(IconName::CircleDashed)
                .size(IconSize::Sm)
                .color(fg.ink(Ink::Muted))
                .into_any_element(),
        };
        let (done_id, remove_id) = (task.id.clone(), task.id.clone());
        let done = match column {
            Column::Done => row_button(
                format!("bot-task-reopen-{}", task.id),
                IconName::RotateCcw,
                "Reopen",
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.set_board_task_done(&done_id, false, cx)),
            ),
            _ => row_button(
                format!("bot-task-done-{}", task.id),
                IconName::Check,
                "Mark done",
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.set_board_task_done(&done_id, true, cx)),
            ),
        };
        let mut row = ListRow::new(format!("bot-task-{}", task.id), task.title.clone())
            .tile(tile)
            .line(self.task_line(task, readiness.as_ref(), column));
        match &readiness {
            Some(Readiness::Blocked(_)) => {
                row = row.trailing(Badge::new("Blocked").tone(BadgeTone::Warning).dot());
            }
            // Ready by its dependencies, but held until the gate is resolved.
            Some(Readiness::Ready) if task.open_gate().is_some() => {
                row = row.trailing(Badge::new("Decision").tone(BadgeTone::Warning).dot());
            }
            Some(Readiness::Ready) => {
                let start_id = task.id.clone();
                row = row
                    .trailing(Badge::new("Ready").tone(BadgeTone::Success).dot())
                    .action(
                        row_button(
                            format!("bot-task-start-{}", task.id),
                            IconName::Play,
                            "Start",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_board_task_now(&start_id, cx)
                        })),
                    );
            }
            None => {}
        }
        let row = row.action(done).action(
            row_button(
                format!("bot-task-remove-{}", task.id),
                IconName::Trash2,
                "Remove from board",
            )
            .on_click(cx.listener(move |this, _, _, cx| this.remove_board_task(&remove_id, cx))),
        );
        let row = match task.session_id.clone() {
            Some(session) => {
                row.on_click(cx.listener(move |this, _, _, cx| this.show_bot_launch(&session, cx)))
            }
            None => row.tooltip(truncate(task.brief(), 400)),
        };
        let decisions = self.render_decisions(task, column, cx);
        if decisions.is_empty() {
            return row.into_any_element();
        }
        div().child(row).children(decisions).into_any_element()
    }

    /// What a task waits on someone to decide: its gate, and its session's
    /// questions to the Bot, each with its choices.
    fn render_decisions(&self, task: &Task, column: Column, cx: &Context<Self>) -> Vec<AnyElement> {
        if column == Column::Done {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(gate) = task.open_gate() {
            let buttons = gate.options.iter().enumerate().map(|(i, option)| {
                let (task, answer) = (task.id.clone(), option.clone());
                Button::new(format!("bot-gate-{}-{i}", task), option.clone())
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Outline)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.resolve_board_gate(&task, answer.clone(), cx)
                    }))
                    .into_any_element()
            });
            out.push(decision(
                format!("Decision: {}", gate.question),
                buttons.collect(),
                cx,
            ));
        }
        if let Some(session) = &task.session_id {
            for ask in self.worker_open_asks(session) {
                let buttons = ask.options.iter().enumerate().map(|(i, option)| {
                    let (id, answer) = (ask.id.clone(), option.clone());
                    Button::new(format!("bot-ask-{}-{i}", ask.id), option.clone())
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Outline)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_worker_ask(&id, answer.clone(), cx)
                        }))
                        .into_any_element()
                });
                out.push(decision(
                    format!("Asks: {}", ask.question),
                    buttons.collect(),
                    cx,
                ));
            }
        }
        out
    }

    /// A session it started off the board, as the sidebar's card would say
    /// it (model, title, project, when, status).
    fn render_launch(&self, launch: SpawnedSession, cx: &Context<Self>) -> AnyElement {
        let now = crate::app::now_ms();
        let id = launch.session_id.clone();
        let loaded = self.sessions.iter().find(|s| s.id == id);
        let title = self.launched_title(&launch);
        let project = self.rail_project_label(&launch.cwd);
        let status = match self.launched_state(&id) {
            Some(LaunchedState::Done) | None => loaded
                .map(|s| crate::app::session_list::format_relative(s.updated_at, now))
                .unwrap_or_default(),
            Some(state) => state.label().to_string(),
        };
        let model = crate::harness::catalog::display_label(&launch.harness, &launch.model);
        let line = [project, model, status]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        ListRow::new(format!("bot-session-{id}"), title)
            .tile(HarnessIcon::new(&launch.harness).size(px(14.0)))
            .line(line)
            .on_click(cx.listener(move |this, _, _, cx| this.show_bot_launch(&id, cx)))
            .into_any_element()
    }
}

/// A question under a task, and its choices; without any, it is answered
/// in the Bot's chat.
fn decision(question: String, buttons: Vec<AnyElement>, cx: &Context<BenCodeApp>) -> AnyElement {
    let fg = cx.theme().colors.fg;
    let choices = if buttons.is_empty() {
        div()
            .mt_1()
            .text_size(Text::Sm.px())
            .text_color(fg.ink(Ink::Faint))
            .child("Answer in the chat")
            .into_any_element()
    } else {
        div()
            .mt_1()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(buttons)
            .into_any_element()
    };
    div()
        .pl(px(44.0))
        .pr_2()
        .pb_2()
        .child(
            div()
                .text_size(Text::Sm.px())
                .text_color(fg.ink(Ink::Body))
                .child(truncate(&question, 400)),
        )
        .child(choices)
        .into_any_element()
}

fn truncate(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}
