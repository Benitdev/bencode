//! Board tasks BenCode starts for a Bot rather than the Bot itself: the
//! Board tab's Start, and a task marked autoStart once the last task it
//! depends on is marked done. Each goes the way `board.start` does
//! (`sessions.start` as the Bot's own conversation, with the task's kept
//! options), so its session is linked, carded and reported as if the Bot
//! had started it. The Bot is told of an autoStart it did not see happen.

use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use gpui::Context;
use serde_json::{Map, Value, json};

use crate::app::BenCodeApp;
use crate::app::agent::TurnInput;
use crate::app::app_calls::Caller;
use crate::app::bot_board::start_input;
use crate::app_cli::input::is_id;
use crate::app_cli::server::AppCall;
use crate::bots::board::{self, Readiness, Task};

/// Why BenCode starts a task, which decides what the Bot is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskStart {
    /// The Board tab's Start: the user sees how it went.
    User,
    /// autoStart after the Bot marked a task done in its turn: its answer
    /// lists what started; a start that fails later is told.
    BotTurn,
    /// autoStart after the user marked a task done: the Bot is told.
    UserDone,
}

/// How long a start (a worktree made first) may take to answer.
const START_TIMEOUT: Duration = Duration::from_secs(120);

/// The request a start BenCode makes for `task` goes by: the same each
/// time, so a second click or a second trigger finds the first session.
fn start_request_id(task: &str) -> String {
    let id = format!("board-{task}");
    if is_id(&id) {
        return id;
    }
    // Task ids are ASCII (`task-<request id>`): keep their distinct end.
    let tail = &task[task.len().saturating_sub(100)..];
    format!("board-{tail}")
}

/// What the Bot is told when tasks started on their own, as (text, the
/// receipt that keeps it from going twice).
pub fn auto_start_notice(started: &[(Task, String)]) -> (String, String) {
    let list = started
        .iter()
        .map(|(task, session)| {
            json!({ "id": task.id, "title": task.title, "sessionId": session, "project": task.project })
        })
        .collect::<Vec<_>>();
    let text = format!(
        "BenCode board notification: the user marked done the last task these board tasks \
         depend on, so BenCode started them on their own (autoStart) with their startOptions. \
         Each one's result comes back as a completion notification. This is an app \
         notification, not a new message from the user: tell the user in a line which tasks \
         started, then end your turn.\n\n{}",
        json!({ "started": list })
    );
    let receipt = format!(
        "board-autostart-{}",
        started.first().map_or("", |(_, session)| session.as_str())
    );
    (text, receipt)
}

/// What the Bot is told when a task it was to start could not.
fn failed_notice(task: &Task, error: &str) -> String {
    format!(
        "BenCode board notification: BenCode could not start board task \"{}\" ({}) on its own: \
         {error}. It stays in To do. This is an app notification, not a new message from the \
         user: tell the user, and start it with app board.start {} once the cause is fixed.",
        task.title,
        task.id,
        json!({ "id": task.id })
    )
}

impl BenCodeApp {
    /// The Board tab's Start, for a task in To do that is Ready.
    pub fn start_board_task_now(&mut self, task: &str, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        let tasks = self.bots.overview.board.as_deref().unwrap_or(&[]);
        let Some(task) = tasks.iter().find(|t| t.id == task) else {
            return;
        };
        if task.session_id.is_some()
            || task.done_at.is_some()
            || board::readiness(task, tasks) != Readiness::Ready
        {
            return;
        }
        let task = task.clone();
        self.start_tasks_for_bot(&bot, vec![task], TaskStart::User, cx);
    }

    /// `tasks` started as the Bot's own conversation would start them.
    /// What started, for the Bot's answer: each task's id, title and
    /// session.
    pub(crate) fn start_tasks_for_bot(
        &mut self,
        bot: &str,
        tasks: Vec<Task>,
        why: TaskStart,
        cx: &mut Context<Self>,
    ) -> Vec<Value> {
        let Some(conversation) = self
            .bot(bot)
            .and_then(|b| b.session_id.clone())
            .filter(|id| self.sessions.iter().any(|s| &s.id == id))
        else {
            self.board_start_failed(bot, "Open the bot's chat once before its tasks can start");
            return Vec::new();
        };
        let mut started = Vec::new();
        for task in tasks {
            let caller = Caller {
                session: conversation.clone(),
                bot: bot.to_string(),
                own: true,
            };
            let request_id = start_request_id(&task.id);
            let session = format!("app-{conversation}-{request_id}");
            let (call, answer) = AppCall::internal("board.start", request_id);
            self.start_session(caller, start_input(&task, None), call, cx);
            if self.await_task_start(bot, task.clone(), answer, why, cx) {
                started.push((task, session));
            }
        }
        if why == TaskStart::UserDone && !started.is_empty() {
            let (text, receipt) = auto_start_notice(&started);
            self.tell_bot(&conversation, text, receipt, cx);
        }
        started
            .into_iter()
            .map(|(task, session)| json!({ "id": task.id, "title": task.title, "sessionId": session }))
            .collect()
    }

    /// A start's answer: nothing more when it launched, else said on the
    /// Board tab (and to the Bot unless the user started it). False when
    /// it failed at once.
    fn await_task_start(
        &mut self,
        bot: &str,
        task: Task,
        answer: Receiver<Value>,
        why: TaskStart,
        cx: &mut Context<Self>,
    ) -> bool {
        // Most starts answer at once; one making a worktree answers later.
        let reply = match answer.try_recv() {
            Ok(reply) => Some(reply),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(json!({ "ok": false, "error": "It was dropped" }))
            }
        };
        if let Some(reply) = reply {
            return self.task_start_landed(bot, &task, reply, why, cx);
        }
        let wait = cx.background_executor().spawn(async move {
            answer.recv_timeout(START_TIMEOUT).unwrap_or_else(|err| {
                let error = match err {
                    RecvTimeoutError::Timeout => "It did not answer in time",
                    RecvTimeoutError::Disconnected => "It was dropped",
                };
                json!({ "ok": false, "error": error })
            })
        });
        let bot = bot.to_string();
        cx.spawn(async move |this, cx| {
            let reply = wait.await;
            let landed = this.update(cx, |this, cx| {
                this.task_start_landed(&bot, &task, reply, why, cx)
            });
            if let Err(err) = landed {
                log::debug!("board task start after app drop: {err:#}");
            }
        })
        .detach();
        true
    }

    fn task_start_landed(
        &mut self,
        bot: &str,
        task: &Task,
        reply: Value,
        why: TaskStart,
        cx: &mut Context<Self>,
    ) -> bool {
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            return true;
        }
        let error = reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("It failed")
            .to_string();
        log::warn!("could not start board task {}: {error}", task.id);
        self.board_start_failed(bot, &format!("Could not start “{}”: {error}", task.title));
        if why != TaskStart::User
            && let Some(conversation) = self.bot(bot).and_then(|b| b.session_id.clone())
        {
            let receipt = format!("board-autostart-failed-{}", start_request_id(&task.id));
            self.tell_bot(&conversation, failed_notice(task, &error), receipt, cx);
        }
        cx.notify();
        false
    }

    fn board_start_failed(&mut self, bot: &str, error: &str) {
        if self.bots.view.as_deref() == Some(bot) {
            self.bots.overview.board_error = Some(error.to_string());
        }
    }

    /// An app notification to the Bot's conversation: now if it is idle,
    /// else after its turn; once per receipt.
    fn tell_bot(
        &mut self,
        conversation: &str,
        text: String,
        receipt: String,
        cx: &mut Context<Self>,
    ) {
        let delivered = self
            .sessions
            .iter()
            .find(|s| s.id == conversation)
            .is_some_and(|s| {
                s.blocks.iter().any(|b| {
                    b.extra.get("appRequestId").and_then(Value::as_str) == Some(receipt.as_str())
                })
            })
            || self.thread(conversation).is_some_and(|t| {
                t.queue.iter().any(|q| {
                    q.extra.get("appRequestId").and_then(Value::as_str) == Some(receipt.as_str())
                })
            });
        if delivered {
            return;
        }
        let mut extra = Map::new();
        extra.insert("internal".into(), json!(true));
        extra.insert("appRequestId".into(), json!(receipt));
        let input = TurnInput {
            text,
            extra,
            // Sent because the board changed, not by the person.
            unattended: true,
            ..Default::default()
        };
        if self.is_agent_running_in(conversation) {
            self.thread_mut(conversation).queue.push(input);
        } else {
            self.send_turn(conversation, input, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_goes_by_one_request_per_task() {
        assert_eq!(start_request_id("task-r1"), "board-task-r1");
        let long = format!("task-{}", "x".repeat(128));
        let id = start_request_id(&long);
        assert!(is_id(&id) && id.starts_with("board-") && long.ends_with(&id[6..]));
    }

    #[test]
    fn the_notice_names_what_started() {
        let task: Task = serde_json::from_value(json!({
            "id": "task-r1", "title": "Ship it", "project": "/p"
        }))
        .unwrap();
        let (text, receipt) = auto_start_notice(&[(task.clone(), "app-c-board-task-r1".into())]);
        assert!(text.starts_with("BenCode board notification"));
        assert!(text.contains(r#""sessionId":"app-c-board-task-r1""#));
        assert_eq!(receipt, "board-autostart-app-c-board-task-r1");
        assert!(failed_notice(&task, "boom").contains(r#"board.start {"id":"task-r1"}"#));
    }
}
