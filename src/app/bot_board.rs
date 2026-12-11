//! A Bot's board on the app (`bots/board.rs`): `board.*` from its chat,
//! `board.start` launching a task's session through `sessions.start` and
//! linking the two (again for a retry), decision gates (`board.gate`,
//! `board.resolveGate`), and the Overview's Board tab acting for the user
//! (start, mark done, reopen, remove, choose a gate's answer, which goes
//! back to the Bot). Tasks BenCode starts itself are in
//! `bot_board_start.rs`.

use gpui::Context;
use serde_json::{Map, Value, json};

use crate::app::BenCodeApp;
use crate::app::app_calls::Caller;
use crate::app::bot_board_start::TaskStart;
use crate::app::bot_files::bot_files_dir;
use crate::app_cli::input::{flag, is_id, optional, required};
use crate::app_cli::server::AppCall;
use crate::bots::board::{self, Column, DEPENDS_MAX, Edit, PROMPT_MAX, Readiness, TITLE_MAX, Task};

/// What `board.list` shows of a prompt.
const PROMPT_PREVIEW: usize = 300;

/// `board.start`'s options, passed on to `sessions.start`.
pub(crate) const START_OPTIONS: [&str; 11] = [
    "harness",
    "model",
    "accountId",
    "modelSettings",
    "effort",
    "runtimeMode",
    "workspaceMode",
    "worktreeBase",
    "worktreeCwd",
    "notifyOnComplete",
    "silenceMinutes",
];

impl BenCodeApp {
    pub fn board_column(&self, task: &Task) -> Column {
        board::column(
            task,
            task.session_id
                .as_deref()
                .and_then(|id| self.launched_state(id)),
        )
    }

    /// A task as `board.*` answers it; `tasks` is the board it is on.
    fn task_view(&self, task: &Task, tasks: &[Task]) -> Value {
        let state = task
            .session_id
            .as_deref()
            .and_then(|id| self.launched_state(id));
        let brief = task.brief();
        let mut view = json!({
            "id": task.id,
            "title": task.title,
            "project": task.project,
            "column": self.board_column(task).id(),
            "prompt": brief.chars().take(PROMPT_PREVIEW).collect::<String>(),
        });
        if brief.chars().count() > PROMPT_PREVIEW {
            view["promptTruncated"] = json!(true);
        }
        if let Some(session) = &task.session_id {
            view["sessionId"] = json!(session);
            view["sessionStatus"] = json!(state.map_or("Not loaded", |s| s.label()));
            let asks: Vec<Value> = self
                .worker_open_asks(session)
                .iter()
                .map(|ask| json!({ "askId": ask.id, "question": ask.question, "options": ask.options }))
                .collect();
            if !asks.is_empty() {
                view["openQuestions"] = json!(asks);
            }
            if let Some(report) = self.worker_report(session) {
                view["workerReport"] = report;
            }
        }
        if let Some(gate) = &task.gate {
            view["gate"] = serde_json::to_value(gate).unwrap_or(Value::Null);
        }
        if let Some(earlier) = task.previous_sessions.last() {
            view["retryOf"] = json!(earlier);
            view["previousSessions"] = json!(task.previous_sessions);
        }
        if !task.depends_on.is_empty() {
            view["dependsOn"] = json!(task.depends_on);
        }
        if task.auto_start {
            view["autoStart"] = json!(true);
        }
        if !task.start_options.is_empty() {
            view["startOptions"] = json!(task.start_options);
        }
        if task.session_id.is_none() && task.done_at.is_none() {
            let readiness = board::readiness(task, tasks);
            view["readiness"] = json!(readiness.id());
            if let Readiness::Blocked(by) = readiness {
                view["blockedBy"] = by
                    .iter()
                    .map(|t| json!({ "id": t.id, "title": t.title }))
                    .collect();
            }
        }
        view
    }

    fn board_view(&self, tasks: &[Task]) -> Value {
        let state = |id: &str| self.launched_state(id);
        let ordered: Vec<Value> = Column::ALL
            .iter()
            .flat_map(|&col| board::in_column(tasks, col, state))
            .map(|task| self.task_view(task, tasks))
            .collect();
        json!({ "tasks": ordered })
    }

    /// `board.*` from a Bot's own conversation.
    pub(crate) fn board_call(
        &mut self,
        caller: Caller,
        action: &str,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = bot_files_dir(&caller.bot) else {
            return call.fail("This bot's folder is unavailable", true);
        };
        let request_id = call.request.request_id.clone();
        let edit = match action {
            "board.list" => None,
            "board.start" => return self.start_board_task(caller, input, call, cx),
            _ => match self.board_edit(&caller, action, &input, &request_id) {
                Ok(edit) => Some(edit),
                Err(error) => return call.fail(error, true),
            },
        };
        let task = cx.background_executor().spawn(async move {
            match edit {
                None => board::load_board(&dir).map(|tasks| (tasks, None, false, Vec::new())),
                Some(edit) => board::update_board(&dir, |tasks| {
                    let (next, touched) = board::apply(tasks.clone(), &edit, crate::app::now_ms())?;
                    let ready: Vec<Task> = board::newly_ready(&tasks, &next)
                        .into_iter()
                        .cloned()
                        .collect();
                    Ok((next.clone(), (next, touched, true, ready)))
                }),
            }
        });
        let bot = caller.bot;
        let action = action.to_string();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| match result {
                Ok((tasks, touched, changed, ready)) => {
                    let mut value = match (action.as_str(), touched) {
                        ("board.list", _) => this.board_view(&tasks),
                        (_, Some(task)) => json!({ "task": this.task_view(&task, &tasks) }),
                        (_, None) => json!({ "removed": true }),
                    };
                    // The Bot made the change in its turn: the answer tells
                    // it what started, no notification needed.
                    if !ready.is_empty() {
                        value["autoStarted"] =
                            json!(this.start_tasks_for_bot(&bot, ready, TaskStart::BotTurn, cx));
                    }
                    call.answer(value);
                    if changed {
                        this.refresh_bot_overview(&bot, cx);
                    }
                }
                Err(error) => call.fail(error, true),
            });
            if let Err(err) = landed {
                log::debug!("board call after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// `board.add`, `board.update` and `board.remove`, checked.
    fn board_edit(
        &self,
        caller: &Caller,
        action: &str,
        input: &Map<String, Value>,
        request_id: &str,
    ) -> Result<Edit, String> {
        match action {
            "board.add" => {
                if !is_id(request_id) {
                    return Err("Invalid request ID".into());
                }
                let title = required(input.get("title"), "title", TITLE_MAX)?;
                let prompt =
                    optional(input.get("prompt"), "prompt", PROMPT_MAX)?.unwrap_or_default();
                let project = self.require_project(caller, input)?;
                let session_id = optional(input.get("sessionId"), "sessionId", 256)?;
                let depends_on = id_list(input.get("dependsOn"), "dependsOn")?.unwrap_or_default();
                let auto_start = flag(input.get("autoStart"), "autoStart", false)?;
                let start_options = start_options(input.get("startOptions"))?.unwrap_or_default();
                if let Some(session) = &session_id
                    && !self
                        .project_sessions(&project)
                        .iter()
                        .any(|s| &s.id == session)
                {
                    return Err("Session was not found in this project".into());
                }
                Ok(Edit::Add {
                    // The request names the task: a retry finds the one it made.
                    id: format!("task-{request_id}"),
                    title,
                    prompt,
                    project,
                    session_id,
                    depends_on,
                    auto_start,
                    start_options,
                })
            }
            "board.update" => {
                let done = match input.get("done") {
                    None => None,
                    some => Some(flag(some, "done", false)?),
                };
                Ok(Edit::Update {
                    id: required(input.get("id"), "id", 256)?,
                    title: optional(input.get("title"), "title", TITLE_MAX)?,
                    prompt: optional(input.get("prompt"), "prompt", PROMPT_MAX)?,
                    done,
                    depends_on: id_list(input.get("dependsOn"), "dependsOn")?,
                    auto_start: match input.get("autoStart") {
                        None => None,
                        some => Some(flag(some, "autoStart", false)?),
                    },
                    start_options: start_options(input.get("startOptions"))?,
                })
            }
            "board.remove" => Ok(Edit::Remove {
                id: required(input.get("id"), "id", 256)?,
            }),
            "board.gate" => Ok(Edit::Gate {
                id: required(input.get("id"), "id", 256)?,
                question: required(input.get("question"), "question", PROMPT_MAX)?,
                options: crate::bots::coordination::options(input.get("options"))?,
            }),
            "board.resolveGate" => Ok(Edit::ResolveGate {
                id: required(input.get("id"), "id", 256)?,
                answer: required(
                    input.get("answer"),
                    "answer",
                    crate::bots::coordination::ANSWER_MAX,
                )?,
                by: "bot",
            }),
            _ => Err(format!("Unknown app action: {action}")),
        }
    }

    /// `board.start`: the task's session, launched as `sessions.start`
    /// would with the task's prompt, project and kept options (those given
    /// win), then linked to it. A task in Review starts again as a retry.
    fn start_board_task(
        &mut self,
        caller: Caller,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let id = match required(input.get("id"), "id", 256) {
            Ok(id) => id,
            Err(error) => return call.fail(error, true),
        };
        let Some(dir) = bot_files_dir(&caller.bot) else {
            return call.fail("This bot's folder is unavailable", true);
        };
        let read = cx
            .background_executor()
            .spawn(async move { board::load_board(&dir) });
        cx.spawn(async move |this, cx| {
            let tasks = read.await;
            let landed = this.update(cx, |this, cx| {
                let tasks = match tasks {
                    Ok(tasks) => tasks,
                    Err(error) => return call.fail(error, true),
                };
                let Some(task) = tasks.iter().find(|t| t.id == id).cloned() else {
                    return call.fail("No task with that id; run board.list", true);
                };
                if task.done_at.is_some() {
                    return call.fail("That task is done; reopen it with board.update first", true);
                }
                if let Some(gate) = task.open_gate() {
                    return call.fail(
                        format!(
                            "That task waits on a decision: {}. Resolve it with board.resolveGate first",
                            gate.question
                        ),
                        true,
                    );
                }
                // A retry of this call finds the session it made.
                let retry = format!("app-{}-{}", caller.session, call.request.request_id);
                let mut retry_of = None;
                if let Some(session) = task.session_id.as_ref().filter(|s| **s != retry) {
                    if this.board_column(&task) != Column::Review {
                        return call.fail(
                            format!(
                                "That task's session {session} has not stopped; follow up with \
                                 sessions.send"
                            ),
                            true,
                        );
                    }
                    retry_of = Some(session.clone());
                }
                if task.session_id.is_none()
                    && let Readiness::Blocked(by) = board::readiness(&task, &tasks)
                {
                    return call.fail(
                        format!(
                            "That task waits on {}; mark them done first, or change its \
                             dependsOn with board.update",
                            blockers_text(&by)
                        ),
                        true,
                    );
                }
                let mut start = start_input(&task, retry_of.as_deref());
                for key in START_OPTIONS {
                    if let Some(value) = input.get(key) {
                        start.insert(key.into(), value.clone());
                    }
                }
                this.start_session(caller, start, call, cx);
            });
            if let Err(err) = landed {
                log::debug!("board start after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// The task `board.start` launched now names its session.
    pub(crate) fn link_board_task(
        &mut self,
        bot: &str,
        task: &str,
        session: &str,
        cx: &mut Context<Self>,
    ) {
        let edit = Edit::Link {
            id: task.to_string(),
            session_id: session.to_string(),
        };
        self.edit_bot_board(bot, edit, cx);
    }

    /// The Board tab's actions on the user's side.
    pub fn set_board_task_done(&mut self, task: &str, done: bool, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        let edit = Edit::Update {
            id: task.to_string(),
            title: None,
            prompt: None,
            done: Some(done),
            depends_on: None,
            auto_start: None,
            start_options: None,
        };
        self.edit_bot_board(&bot, edit, cx);
    }

    pub fn remove_board_task(&mut self, task: &str, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        self.edit_bot_board(
            &bot,
            Edit::Remove {
                id: task.to_string(),
            },
            cx,
        );
    }

    /// The user's choice on a gate, from the Board: the task is let go and
    /// its Bot hears the answer.
    pub fn resolve_board_gate(&mut self, task: &str, answer: String, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        let Some(dir) = bot_files_dir(&bot) else {
            return;
        };
        let edit = Edit::ResolveGate {
            id: task.to_string(),
            answer,
            by: "user",
        };
        let task = cx.background_executor().spawn(async move {
            board::update_board(&dir, |tasks| {
                let (next, touched) = board::apply(tasks.clone(), &edit, crate::app::now_ms())?;
                let ready: Vec<Task> = board::newly_ready(&tasks, &next)
                    .into_iter()
                    .cloned()
                    .collect();
                Ok((next, (touched, ready)))
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| {
                match result {
                    Ok((Some(task), ready)) => {
                        this.bots.overview.board_error = None;
                        // An autoStart task the gate held starts now; the
                        // gate's notice says so.
                        let started = if ready.is_empty() {
                            Vec::new()
                        } else {
                            this.start_tasks_for_bot(&bot, ready, TaskStart::UserGate, cx)
                        };
                        this.post_gate_notice(&bot, &task, &started, cx);
                    }
                    Ok((None, _)) => {}
                    Err(err) => {
                        log::warn!("could not resolve the gate: {err}");
                        this.bots.overview.board_error = Some(err);
                    }
                }
                this.refresh_bot_overview(&bot, cx);
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("gate resolved after app drop: {err:#}");
            }
        })
        .detach();
    }

    pub fn toggle_board_done(&mut self, cx: &mut Context<Self>) {
        self.bots.overview.done_open = !self.bots.overview.done_open;
        cx.notify();
    }

    fn edit_bot_board(&mut self, bot: &str, edit: Edit, cx: &mut Context<Self>) {
        let Some(dir) = bot_files_dir(bot) else {
            return;
        };
        let task = cx.background_executor().spawn(async move {
            board::update_board(&dir, |tasks| {
                let (next, _) = board::apply(tasks.clone(), &edit, crate::app::now_ms())?;
                let ready: Vec<Task> = board::newly_ready(&tasks, &next)
                    .into_iter()
                    .cloned()
                    .collect();
                Ok((next, ready))
            })
        });
        let bot = bot.to_string();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| {
                let ready = match result {
                    Ok(ready) => {
                        this.bots.overview.board_error = None;
                        ready
                    }
                    Err(err) => {
                        log::warn!("could not change the bot's board: {err}");
                        this.bots.overview.board_error = Some(err);
                        Vec::new()
                    }
                };
                // Done marked here, not in the Bot's turn: it is told.
                if !ready.is_empty() {
                    this.start_tasks_for_bot(&bot, ready, TaskStart::UserDone, cx);
                }
                this.refresh_bot_overview(&bot, cx);
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("board changed after app drop: {err:#}");
            }
        })
        .detach();
    }
}

/// What `sessions.start` gets for `task`, before any options: its brief,
/// its project, and the task (with the run it retries) to link and report.
pub(crate) fn start_input(task: &Task, retry_of: Option<&str>) -> Map<String, Value> {
    let mut start = task.start_options.clone();
    start.insert("prompt".into(), json!(task.brief()));
    start.insert("project".into(), json!(task.project));
    start.insert("taskId".into(), json!(task.id));
    start.insert("taskTitle".into(), json!(task.title));
    if let Some(session) = retry_of {
        start.insert("retryOf".into(), json!(session));
    }
    start
}

/// `"Title" (id), …` for an error.
fn blockers_text(by: &[&Task]) -> String {
    by.iter()
        .map(|t| format!("\"{}\" ({})", t.title, t.id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A list of task ids (`dependsOn`); an empty list clears it.
fn id_list(value: Option<&Value>, name: &str) -> Result<Option<Vec<String>>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let list = value
        .as_array()
        .ok_or_else(|| format!("{name} must be an array of task ids"))?;
    if list.len() > DEPENDS_MAX {
        return Err(format!("{name} takes at most {DEPENDS_MAX} task ids"));
    }
    list.iter()
        .map(|id| required(Some(id), name, 256))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// `startOptions`: `board.start`'s options, kept for a start the Bot does
/// not call itself. Their values are checked when it starts.
fn start_options(value: Option<&Value>) -> Result<Option<Map<String, Value>>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let options = value
        .as_object()
        .ok_or_else(|| "startOptions must be an object of board.start's options".to_string())?;
    if let Some(key) = options
        .keys()
        .find(|k| !START_OPTIONS.contains(&k.as_str()))
    {
        return Err(format!(
            "Unknown start option {key}; startOptions takes {}",
            START_OPTIONS.join(", ")
        ));
    }
    if value.to_string().len() > 4_000 {
        return Err("startOptions is too long".into());
    }
    Ok(Some(options.clone()))
}
