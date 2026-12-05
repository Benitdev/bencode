//! Sessions a Bot's chat started, reporting back to it (`bots/coordination.rs`
//! on the app): which sessions are workers, their `report.*` calls (the
//! only part of `bencode app` they reach), the questions they wait on and
//! `sessions.answer`, their notices as hidden turns of the Bot, and the
//! watch that tells the Bot when one goes quiet.
//!
//! A `report.wait` call is held here up to `WAIT_SLICE_MS` and answered the
//! moment its question is; the CLI calls again until its own `timeoutMs`
//! ends (`app_cli/report.rs`). An answer that comes after the worker
//! stopped waiting reaches it as its next message.

use std::collections::HashMap;
use std::time::Duration;

use gpui::Context;
use serde_json::{Map, Value, json};

use crate::app::BenCodeApp;
use crate::app::agent::TurnInput;
use crate::app::app_calls::Caller;
use crate::app_cli::input::required;
use crate::app_cli::server::AppCall;
use crate::bots::coordination::{
    self, ANSWER_MAX, About, Ask, AskBook, NOTICE_KEY, Outcome, Report, WORKER_KEY, WorkerTag,
};

/// How often the silence watch looks, while a worker runs.
const SILENCE_TICK: Duration = Duration::from_secs(60);

/// A session a Bot's chat started, and where its reports go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkerLink {
    pub session: String,
    pub bot: String,
    /// The Bot's chat, which hears from it.
    pub bot_session: String,
    pub project: String,
    pub silence_minutes: u64,
}

/// What a worker last said of itself.
#[derive(Default)]
struct Seen {
    /// When its current turn started.
    turn_started: i64,
    last_report: i64,
    note: Option<String>,
    done: Option<(Outcome, String)>,
    /// When its Bot was last told it went quiet.
    silence_told: Option<i64>,
}

/// A `report.wait` call held until its question is answered.
struct Waiter {
    id: u64,
    ask: String,
    call: AppCall,
}

#[derive(Default)]
pub struct WorkersState {
    asks: AskBook,
    waiters: Vec<Waiter>,
    next_waiter: u64,
    seen: HashMap<String, Seen>,
    /// The silence watch is ticking.
    watching: bool,
}

/// What a worker's launch carries: the tag on its message and the rules
/// its agent reads after the prompt.
pub(super) fn launch_extra(
    bot: &str,
    bot_item_chat: Option<&str>,
    bot_name: &str,
    silence_minutes: u64,
    prompt: &str,
) -> (Value, String) {
    let tag = WorkerTag {
        bot: bot.to_string(),
        bot_item_chat: bot_item_chat.map(str::to_string),
        silence_minutes,
    };
    let rules = coordination::worker_rules(bot_name, &crate::app_cli::command(), silence_minutes);
    (
        serde_json::to_value(tag).unwrap_or(Value::Null),
        format!("{prompt}\n\n{rules}"),
    )
}

impl BenCodeApp {
    /// The Bot `session_id` works for, when its chat started it (its launch
    /// message is tagged) and the Bot is still there.
    pub(crate) fn worker_link(&self, session_id: &str) -> Option<WorkerLink> {
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        if self.is_bot_session(session_id) || self.is_habit_run(session_id) {
            return None;
        }
        let tag = session
            .blocks
            .iter()
            .find(|b| b.role == "user")?
            .extra
            .get(WORKER_KEY)?;
        let tag: WorkerTag = serde_json::from_value(tag.clone()).ok()?;
        let bot = self.bot(&tag.bot)?;
        let bot_session = match tag.bot_item_chat {
            Some(id) => id,
            None => bot.session_id.clone()?,
        };
        Some(WorkerLink {
            session: session_id.to_string(),
            bot: bot.id.clone(),
            bot_session,
            project: session.cwd.clone(),
            silence_minutes: tag.silence_minutes,
        })
    }

    fn about<'a>(&'a self, worker: &'a WorkerLink) -> (String, &'a str, &'a str) {
        let title = self
            .sessions
            .iter()
            .find(|s| s.id == worker.session)
            .map(|s| crate::app::session_list::display_title(&s.title, &s.harness))
            .unwrap_or_default();
        (title, &worker.session, &worker.project)
    }

    /// `report.*` from a worker's turn; anything else it is refused.
    pub(crate) fn worker_call(
        &mut self,
        worker: WorkerLink,
        action: &str,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        if !action.starts_with("report.") {
            return call.fail(
                "This session was started by a bot: it can only report to it with report.done, \
                 report.heartbeat, report.ask, report.wait and report.escalate",
                false,
            );
        }
        let report = match coordination::parse(action, &input) {
            Ok(report) => report,
            Err(error) => return call.fail(error, true),
        };
        let now = crate::app::now_ms();
        let request = call.request.request_id.clone();
        let seen = self
            .bot_sessions
            .workers
            .seen
            .entry(worker.session.clone())
            .or_default();
        seen.last_report = now;
        match report {
            Report::Heartbeat { note } => {
                if note.is_some() {
                    seen.note = note;
                }
                call.answer(json!({ "recorded": true }));
            }
            Report::Done { outcome, summary } => {
                seen.done = Some((outcome, summary));
                call.answer(json!({ "recorded": true, "outcome": outcome.id() }));
            }
            Report::Escalate { reason } => {
                let (title, session, project) = self.about(&worker);
                let about = About {
                    session,
                    project,
                    title: &title,
                };
                let (text, meta) = coordination::escalation_notice(&about, &reason);
                let receipt = format!("worker-escalate-{}-{request}", worker.session);
                self.post_notice(&worker.bot_session, &receipt, text, meta, cx);
                call.answer(json!({ "delivered": true }));
            }
            Report::Ask { question, options } => {
                let (ask, fresh) = self.bot_sessions.workers.asks.open(
                    || crate::app::ids::unique_id("ask"),
                    &worker.session,
                    &request,
                    question,
                    options,
                    now,
                );
                let (ask, status) = (ask.clone(), ask.status());
                if fresh {
                    let (title, session, project) = self.about(&worker);
                    let about = About {
                        session,
                        project,
                        title: &title,
                    };
                    let (text, meta) = coordination::ask_notice(&about, &ask);
                    let receipt = format!("worker-ask-{}", ask.id);
                    self.post_notice(&worker.bot_session, &receipt, text, meta, cx);
                    // The Board shows the question under its task.
                    cx.notify();
                }
                if ask.answer.is_some() {
                    self.bot_sessions.workers.asks.mark_delivered(&ask.id);
                }
                call.answer(status);
            }
            Report::Wait { ask, timeout_ms } => {
                self.hold_wait(&worker, &ask, timeout_ms, call, cx);
            }
        }
    }

    /// `report.wait`: answered now if its question is, else when it is or
    /// when the slice ends.
    fn hold_wait(
        &mut self,
        worker: &WorkerLink,
        ask: &str,
        timeout_ms: u64,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let workers = &mut self.bot_sessions.workers;
        let Some(found) = workers.asks.get(ask).filter(|a| a.worker == worker.session) else {
            return call.fail("No question with that askId from this session", true);
        };
        if found.answer.is_some() {
            let status = found.status();
            workers.asks.mark_delivered(ask);
            return call.answer(status);
        }
        let id = workers.next_waiter;
        workers.next_waiter += 1;
        workers.waiters.push(Waiter {
            id,
            ask: ask.to_string(),
            call,
        });
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(timeout_ms));
        cx.spawn(async move |this, cx| {
            timer.await;
            let landed = this.update(cx, |this, _| {
                let workers = &mut this.bot_sessions.workers;
                if let Some(index) = workers.waiters.iter().position(|w| w.id == id) {
                    let waiter = workers.waiters.remove(index);
                    let status = workers.asks.get(&waiter.ask).map_or(
                        json!({ "askId": waiter.ask, "status": "pending" }),
                        Ask::status,
                    );
                    waiter.call.answer(status);
                }
            });
            if let Err(err) = landed {
                log::debug!("report.wait ended after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// `sessions.answer` from a Bot's chat: a question one of its own
    /// workers asked.
    pub(super) fn answer_worker_call(
        &mut self,
        caller: &Caller,
        input: &Map<String, Value>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if !caller.own {
            return Err("Only a bot's own conversation can answer its sessions".into());
        }
        let session = required(input.get("sessionId"), "sessionId", 256)?;
        let ask = required(input.get("askId"), "askId", 128)?;
        let answer = required(input.get("answer"), "answer", ANSWER_MAX)?;
        let worker = self
            .worker_link(&session)
            .filter(|w| w.bot == caller.bot)
            .ok_or_else(|| "That session was not started by you".to_string())?;
        let asked = self
            .bot_sessions
            .workers
            .asks
            .get(&ask)
            .is_some_and(|a| a.worker == worker.session);
        if !asked {
            return Err("That session has no question with that askId".into());
        }
        self.answer_ask(&worker, &ask, answer, "bot", Some(caller), cx)
    }

    /// The user's answer, from the Board.
    pub fn answer_worker_ask(&mut self, ask: &str, answer: String, cx: &mut Context<Self>) {
        let Some(worker) = self
            .bot_sessions
            .workers
            .asks
            .get(ask)
            .and_then(|a| self.worker_link(&a.worker))
        else {
            return;
        };
        if let Err(err) = self.answer_ask(&worker, ask, answer, "user", None, cx) {
            log::warn!("answer not taken: {err}");
        }
    }

    /// `ask` answered: to the worker's held waits, else as its next message
    /// once it is idle. A Bot's answer sent as a message is watched, so its
    /// result comes back with the Bot's current group.
    fn answer_ask(
        &mut self,
        worker: &WorkerLink,
        ask: &str,
        answer: String,
        by: &'static str,
        caller: Option<&Caller>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let workers = &mut self.bot_sessions.workers;
        let status = workers.asks.answer(ask, answer, by)?.status();
        let mut delivered = false;
        let mut index = 0;
        while index < workers.waiters.len() {
            if workers.waiters[index].ask == ask {
                workers.waiters.remove(index).call.answer(status.clone());
                delivered = true;
            } else {
                index += 1;
            }
        }
        if delivered {
            workers.asks.mark_delivered(ask);
        } else if !self.is_agent_running_in(&worker.session) {
            delivered = self.deliver_answers(worker, caller, cx);
        }
        cx.notify();
        let mut out = json!({ "sessionId": worker.session, "askId": ask, "answered": true });
        out["delivered"] = json!(if delivered { "now" } else { "whenItAsksAgain" });
        Ok(out)
    }

    /// The answers an idle worker has not had, as one message to it.
    fn deliver_answers(
        &mut self,
        worker: &WorkerLink,
        caller: Option<&Caller>,
        cx: &mut Context<Self>,
    ) -> bool {
        let asks: Vec<Ask> = self
            .bot_sessions
            .workers
            .asks
            .undelivered(&worker.session)
            .into_iter()
            .cloned()
            .collect();
        if asks.is_empty() {
            return false;
        }
        if let Some(why) = self.turn_blocked(&worker.session) {
            log::warn!("answer to {} not sent: it {why}", worker.session);
            return false;
        }
        let text = coordination::answer_message(&asks.iter().collect::<Vec<_>>());
        let receipt = format!("worker-answer-{}", asks[0].id);
        let mut extra = Map::new();
        extra.insert("appRequestId".into(), json!(receipt));
        self.send_turn(
            &worker.session,
            TurnInput {
                text: text.clone(),
                extra,
                unattended: true,
                ..Default::default()
            },
            cx,
        );
        if let Some(caller) = caller {
            self.watch_session(
                caller,
                &receipt,
                &worker.session,
                &worker.project,
                &text,
                None,
            );
            if !self.is_agent_running_in(&worker.session) {
                self.session_turn_settled(
                    &worker.session,
                    Some(crate::harness::DoneStatus::Failed),
                    cx,
                );
            }
        }
        for ask in &asks {
            self.bot_sessions.workers.asks.mark_delivered(&ask.id);
        }
        true
    }

    /// A notice from a worker as a hidden turn of its Bot: now if idle,
    /// else after the turn it is in.
    fn post_notice(
        &mut self,
        bot_session: &str,
        receipt: &str,
        text: String,
        meta: Value,
        cx: &mut Context<Self>,
    ) {
        let mut extra = Map::new();
        extra.insert("internal".into(), json!(true));
        extra.insert("appRequestId".into(), json!(receipt));
        extra.insert(NOTICE_KEY.into(), meta);
        let input = TurnInput {
            text,
            extra,
            unattended: true,
            ..Default::default()
        };
        self.post_to_bot(bot_session, receipt, input, cx);
    }

    /// The user resolved a gate on the Board: the Bot carries on, told
    /// what started on its own because of it.
    pub(crate) fn post_gate_notice(
        &mut self,
        bot: &str,
        task: &crate::bots::board::Task,
        auto_started: &[Value],
        cx: &mut Context<Self>,
    ) {
        let (Some(bot_session), Some(gate)) = (
            self.bot(bot).and_then(|b| b.session_id.clone()),
            task.gate.as_ref(),
        ) else {
            return;
        };
        let answer = gate.answer.as_deref().unwrap_or("");
        let (text, meta) =
            coordination::gate_notice(&task.id, &task.title, &gate.question, answer, auto_started);
        let receipt = format!("board-gate-{}-{}", task.id, gate.resolved_at.unwrap_or(0));
        self.post_notice(&bot_session, &receipt, text, meta, cx);
    }

    /// What the worker said when it finished (`report.done`), for its
    /// completion report and the board.
    pub(crate) fn worker_report(&self, session_id: &str) -> Option<Value> {
        let seen = self.bot_sessions.workers.seen.get(session_id)?;
        let mut out = Map::new();
        if let Some((outcome, summary)) = &seen.done {
            out.insert("outcome".into(), json!(outcome.id()));
            out.insert("summary".into(), json!(summary));
        }
        if let Some(note) = &seen.note {
            out.insert("lastHeartbeat".into(), json!(note));
        }
        (!out.is_empty()).then_some(Value::Object(out))
    }

    /// The questions `session` waits on, oldest first.
    pub fn worker_open_asks(&self, session_id: &str) -> Vec<&Ask> {
        self.bot_sessions
            .workers
            .asks
            .open_for(session_id)
            .collect()
    }

    /// A turn of a worker starts: its last report is cleared and the
    /// silence watch runs while it works.
    pub(crate) fn follow_worker_turn(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.worker_link(session_id).is_none() {
            return;
        }
        let workers = &mut self.bot_sessions.workers;
        workers.asks.forget_delivered(session_id);
        workers.seen.insert(
            session_id.to_string(),
            Seen {
                turn_started: crate::app::now_ms(),
                ..Seen::default()
            },
        );
        if workers.watching {
            return;
        }
        workers.watching = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SILENCE_TICK).await;
                match this.update(cx, |this, cx| this.check_worker_silence(cx)) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(err) => {
                        log::debug!("silence watch after app drop: {err:#}");
                        break;
                    }
                }
            }
        })
        .detach();
    }

    /// A worker's turn ended: its held waits end with it, and answers it
    /// missed go to it now when `deliver` (it was not stopped).
    pub(super) fn worker_turn_settled(
        &mut self,
        session_id: &str,
        deliver: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(worker) = self.worker_link(session_id) else {
            return;
        };
        let workers = &mut self.bot_sessions.workers;
        let asks = &workers.asks;
        let (ended, kept): (Vec<Waiter>, Vec<Waiter>) = workers
            .waiters
            .drain(..)
            .partition(|w| asks.get(&w.ask).is_some_and(|a| a.worker == session_id));
        workers.waiters = kept;
        for waiter in ended {
            waiter.call.fail("The session's turn ended", false);
        }
        if deliver {
            self.deliver_answers(&worker, None, cx);
        }
    }

    /// One look of the silence watch; whether it goes on (a worker runs).
    fn check_worker_silence(&mut self, cx: &mut Context<Self>) -> bool {
        let now = crate::app::now_ms();
        let running: Vec<String> = self
            .bot_sessions
            .workers
            .seen
            .keys()
            .filter(|id| self.is_agent_running_in(id))
            .cloned()
            .collect();
        for id in &running {
            let Some(worker) = self.worker_link(id) else {
                continue;
            };
            // Waiting on an answer or a permission is not silence.
            if self.pending_permission_for(id).is_some()
                || self.bot_sessions.workers.asks.open_for(id).next().is_some()
            {
                continue;
            }
            let updated = self
                .sessions
                .iter()
                .find(|s| s.id == *id)
                .map_or(0, |s| s.updated_at);
            let Some(seen) = self.bot_sessions.workers.seen.get(id) else {
                continue;
            };
            let last = updated.max(seen.last_report).max(seen.turn_started);
            if !coordination::silence_due(now, last, seen.silence_told, worker.silence_minutes) {
                continue;
            }
            let note = seen.note.clone();
            if let Some(seen) = self.bot_sessions.workers.seen.get_mut(id) {
                seen.silence_told = Some(now);
            }
            let (title, session, project) = self.about(&worker);
            let about = About {
                session,
                project,
                title: &title,
            };
            let (text, meta) =
                coordination::silence_notice(&about, (now - last) / 60_000, note.as_deref());
            let receipt = format!("worker-silent-{id}-{now}");
            self.post_notice(&worker.bot_session, &receipt, text, meta, cx);
        }
        let going = !running.is_empty();
        self.bot_sessions.workers.watching = going;
        going
    }
}
