//! Codex CLI via `codex app-server`: one process per turn, speaking the
//! app-server's JSON-RPC (JSON lines) over stdio, after T3 Code's Codex
//! adapter. A turn binds the thread (`thread/resume`, else `thread/start`),
//! sends one `turn/start` and ends with `turn/completed`. Codex asks its
//! approvals and questions as server requests, which become
//! `PermissionRequest`s; a follow-up sent mid-turn is a `turn/steer`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result};
use serde_json::{Map, Value, json};

use crate::harness::accounts::AccountProfile;
use crate::harness::acp::{self, METHOD_NOT_FOUND, QUESTION_TOOL, error_message};
use crate::harness::attachments::{Attachment, codex_input};
use crate::harness::events::{
    AgentEvent, DoneStatus, PermissionRequest, TaskItem, TaskStatus, TurnMetrics,
};
use crate::harness::patch::EditPatch;
use crate::harness::probe::AppServer;
use crate::harness::process::{Launch, LineParser, ProcessSpec, StdinMode};
use crate::harness::resolver::HarnessResolver;
use crate::harness::{PermissionPolicy, SpawnRequest, str_field, with_attached_files};

pub mod session_files;
mod subagents;

pub(super) fn spawn(req: &SpawnRequest, launch: Launch) -> Result<()> {
    let program = HarnessResolver::resolve_codex().unwrap_or_else(|| "codex".into());
    let mut parser = CodexParser::new(req);
    let spec = build_spec(req, program, &mut parser);
    launch.spawn(spec, parser)
}

fn build_spec(req: &SpawnRequest, program: PathBuf, parser: &mut CodexParser) -> ProcessSpec {
    ProcessSpec {
        program,
        args: build_args(req),
        cwd: req.cwd.clone(),
        stdin: StdinMode::Protocol {
            initial: format!("{}\n", parser.initialize()),
        },
        account: req.account.clone(),
        env: super::app_env_with_computer(req),
    }
}

/// How long a thread edit may take (the app-server loads the thread).
const REWIND_TIMEOUT: Duration = Duration::from_secs(30);

/// MonoCode `rewindCodexLastTurn`: reverts `thread_id` to before its latest
/// user turn, so an edited prompt can be sent in its place. A short-lived
/// `codex app-server` loads the thread and reverts it. Blocking; run it on a
/// background executor.
pub fn rewind_last_turn(
    thread_id: &str,
    cwd: &Path,
    account: Option<&AccountProfile>,
) -> Result<()> {
    let program = HarnessResolver::resolve_codex().context("Codex is not installed")?;
    let mut server = AppServer::open(&program, cwd, REWIND_TIMEOUT, account)?;
    server.call(
        "thread/resume",
        json!({ "threadId": thread_id, "cwd": cwd.to_string_lossy() }),
    )?;
    let page = server.call(
        "thread/turns/list",
        json!({
            "threadId": thread_id,
            "limit": 100,
            "sortDirection": "desc",
            "itemsView": "summary",
        }),
    )?;
    let before = last_user_turn_id(&page).context("Codex did not expose a user turn id to edit")?;
    server.call(
        "thread/revert",
        json!({ "threadId": thread_id, "beforeTurnId": before }),
    )?;
    Ok(())
}

/// MonoCode `lastUserTurnId`: the newest turn (the page is newest first)
/// holding a user message.
fn last_user_turn_id(page: &Value) -> Option<&str> {
    page.get("data")?
        .as_array()?
        .iter()
        .find(|turn| {
            turn.get("items")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| str_field(item, "type") == Some("userMessage"))
                })
        })
        .and_then(|turn| str_field(turn, "id"))
}

/// `codex app-server` and the `-c` overrides for the MCP servers BenCode
/// offers this turn; everything else travels in the protocol.
fn build_args(req: &SpawnRequest) -> Vec<String> {
    let mut args: Vec<String> = vec!["app-server".into()];
    for launch in &req.mcp_servers {
        // TOML values; a JSON string or array of strings is one.
        let key = format!("mcp_servers.{}", launch.name);
        let command = serde_json::to_string(&launch.command).unwrap_or_default();
        let launch_args = serde_json::to_string(&launch.args).unwrap_or_default();
        args.extend([
            "-c".into(),
            format!("{key}.command={command}"),
            "-c".into(),
            format!("{key}.args={launch_args}"),
        ]);
        if launch.name == crate::mcp::COMPUTER_SERVER {
            let name = crate::mcp::COMPUTER_TURN_ENV;
            // BenCode authenticates this server and asks the user before it
            // acts, so Codex need not ask again.
            args.extend([
                "-c".into(),
                format!(r#"{key}.env_vars=["{name}"]"#),
                "-c".into(),
                format!(r#"{key}.default_tools_approval_mode="approve""#),
            ]);
        } else if launch.name == crate::mcp::BROWSER_SERVER {
            let name = crate::mcp::BROWSER_TURN_ENV;
            args.extend(["-c".into(), format!(r#"{key}.env_vars=["{name}"]"#)]);
        } else if launch.name == crate::mcp::BACKLOG_SERVER {
            // A minute by default.
            let seconds = crate::mcp::BACKLOG_TOOL_TIMEOUT.as_secs();
            args.extend(["-c".into(), format!("{key}.tool_timeout_sec={seconds}")]);
        }
    }
    args
}

/// A setting that is safe to pass on: no control characters.
fn setting(req: &SpawnRequest, key: &str) -> Option<String> {
    req.settings
        .get(key)
        .filter(|v| !v.is_empty() && !v.chars().any(|c| c.is_control()))
        .cloned()
}

/// T3 Code `codexRuntimeModeTurnDefaults`: `turn/start`'s approval policy,
/// who reviews approvals, and the sandbox, for the thread's access mode.
/// `network` opens the workspace sandbox to the network (MonoCode
/// `withNetwork`: `bencode app` needs the app's socket).
fn turn_policy(permission: PermissionPolicy, plan: bool, network: bool) -> (Value, Value, Value) {
    let workspace = || {
        let mut sandbox = json!({ "type": "workspaceWrite" });
        if network {
            sandbox["networkAccess"] = json!(true);
        }
        sandbox
    };
    let read_only = || json!({ "type": "readOnly" });
    match permission {
        // Plan mode only reads, whatever the access mode.
        _ if plan => (json!("never"), json!("user"), read_only()),
        PermissionPolicy::Ask => (json!("untrusted"), json!("user"), read_only()),
        PermissionPolicy::AcceptEdits => (json!("on-request"), json!("user"), workspace()),
        PermissionPolicy::Auto => (json!("on-request"), json!("auto_review"), workspace()),
        PermissionPolicy::AutoApprove => (
            json!({ "granular": {
                "mcp_elicitations": true,
                "request_permissions": false,
                "rules": false,
                "sandbox_approval": false,
                "skill_approval": false,
            }}),
            json!("user"),
            json!({ "type": "dangerFullAccess" }),
        ),
    }
}

/// What a client request was for, so its response knows the next step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Initialize,
    Thread,
    Turn,
}

/// The turn's token spend: each model request's `last` usage, added up.
#[derive(Default)]
struct Spent {
    input: u64,
    cached: u64,
    output: u64,
    reported: bool,
}

pub struct CodexParser {
    cwd: String,
    input: Vec<Value>,
    resume_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    service_tier: Option<String>,
    permission: PermissionPolicy,
    plan: bool,
    network: bool,
    compact: bool,
    next_id: u64,
    /// The one handshake or turn request in flight.
    waiting: Option<(u64, Step)>,
    thread_id: Option<String>,
    turn_id: Option<String>,
    /// `Done` went out.
    finished: bool,
    /// Follow-ups waiting for the turn to have an id.
    queued_steers: Vec<(u64, Vec<Value>)>,
    /// `turn/steer` request ids, to the steer they carry.
    steers: HashMap<u64, u64>,
    steer_outcomes: Vec<(u64, bool)>,
    /// Tool items announced.
    tools: HashSet<String>,
    subagents: subagents::Subagents,
    /// A `fileChange` item's changes by thread and item, for its approval.
    file_changes: HashMap<(String, String), Value>,
    /// Message, plan and reasoning items that streamed deltas.
    streamed: HashSet<String>,
    /// Reasoning items that streamed summary deltas, preferred over raw text.
    summary_streamed: HashSet<String>,
    /// Text went out, and which message item it came from.
    wrote_text: bool,
    text_item: Option<String>,
    /// The reasoning part thinking last came from.
    thought_part: Option<(String, i64)>,
    /// Requests the user is asked: JSON-RPC id (as JSON) to `request_id`.
    pending: HashMap<String, String>,
    spent: Spent,
    /// Last cumulative `tokenUsage.total` seen, to skip duplicate notifications.
    last_usage_total: Option<(u64, u64, u64, u64)>,
    /// What the last error said: `turn/completed` repeats it.
    last_error: Option<String>,
    /// `UsageLimited` was sent for this turn.
    limited: bool,
    /// When the account's used-up limits lift (epoch ms), as last reported.
    spent_until: Option<i64>,
    replies: Vec<String>,
}

impl CodexParser {
    fn new(req: &SpawnRequest) -> Self {
        Self {
            cwd: req.cwd.clone(),
            input: codex_input(&req.prompt, &req.attachments),
            resume_id: req.resume_id.clone().filter(|id| !id.trim().is_empty()),
            model: req.model.clone().filter(|m| !m.trim().is_empty()),
            effort: setting(req, "reasoningEffort"),
            service_tier: setting(req, "serviceTier").filter(|t| t != "default"),
            permission: req.permission,
            plan: req.plan,
            network: req.app.is_some(),
            compact: req.compact,
            next_id: 0,
            waiting: None,
            thread_id: None,
            turn_id: None,
            finished: false,
            queued_steers: Vec::new(),
            steers: HashMap::new(),
            steer_outcomes: Vec::new(),
            tools: HashSet::new(),
            subagents: Default::default(),
            file_changes: HashMap::new(),
            streamed: HashSet::new(),
            summary_streamed: HashSet::new(),
            wrote_text: false,
            text_item: None,
            thought_part: None,
            pending: HashMap::new(),
            spent: Spent::default(),
            last_usage_total: None,
            last_error: None,
            limited: false,
            spent_until: None,
            replies: Vec::new(),
        }
    }

    /// The first line on stdin.
    fn initialize(&mut self) -> String {
        let params = json!({
            "clientInfo": {
                "name": "bencode",
                "title": "BenCode",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": { "experimentalApi": true },
        });
        self.request_line("initialize", params, Step::Initialize)
    }

    fn request_line(&mut self, method: &str, params: Value, step: Step) -> String {
        self.next_id += 1;
        self.waiting = Some((self.next_id, step));
        json!({ "id": self.next_id, "method": method, "params": params }).to_string()
    }

    fn request(&mut self, method: &str, params: Value, step: Step) {
        let line = self.request_line(method, params, step);
        self.replies.push(line);
    }

    fn respond(&mut self, id: &Value, result: Value) {
        self.replies
            .push(json!({ "id": id, "result": result }).to_string());
    }

    fn on_response(
        &mut self,
        step: Step,
        outcome: Result<&Value, String>,
        events: &mut Vec<AgentEvent>,
    ) {
        match (step, outcome) {
            (Step::Initialize, Ok(_)) => {
                self.replies
                    .push(json!({ "method": "initialized" }).to_string());
                match self.resume_id.clone() {
                    Some(id) => self.request(
                        "thread/resume",
                        json!({ "threadId": id, "cwd": self.cwd }),
                        Step::Thread,
                    ),
                    None if self.compact => self.fail(
                        "Codex has no saved thread for this chat to compact.",
                        events,
                    ),
                    None => {
                        let mut params = json!({ "cwd": self.cwd });
                        if let Some(model) = &self.model {
                            params["model"] = json!(model);
                        }
                        self.request("thread/start", params, Step::Thread);
                    }
                }
            }
            (Step::Initialize, Err(err)) => {
                self.fail(&format!("Codex did not start: {err}"), events)
            }
            (Step::Thread, Ok(result)) => {
                let Some(id) = result
                    .pointer("/thread/id")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or_else(|| self.resume_id.clone())
                else {
                    self.fail("Codex did not return a thread id", events);
                    return;
                };
                self.thread_id = Some(id.clone());
                events.push(AgentEvent::SessionStarted {
                    provider_session_id: id,
                    started_over: false,
                });
                self.start_turn(events);
            }
            (Step::Thread, Err(err)) => {
                self.fail(&format!("Codex could not open the thread: {err}"), events)
            }
            (Step::Turn, Ok(result)) => {
                if self.turn_id.is_none() {
                    self.turn_id = result
                        .pointer("/turn/id")
                        .and_then(Value::as_str)
                        .map(String::from);
                }
                self.flush_steers();
            }
            (Step::Turn, Err(err)) => self.fail(&err, events),
        }
    }

    fn start_turn(&mut self, events: &mut Vec<AgentEvent>) {
        if self.compact {
            self.fail("Codex cannot compact a thread from BenCode yet.", events);
            return;
        }
        if self.input.is_empty() {
            self.finish(DoneStatus::Completed, events);
            return;
        }
        let (approval, reviewer, sandbox) = turn_policy(self.permission, self.plan, self.network);
        let mut params = json!({
            "threadId": self.thread_id,
            "input": self.input,
            "cwd": self.cwd,
            "approvalPolicy": approval,
            "approvalsReviewer": reviewer,
            "sandboxPolicy": sandbox,
        });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.effort {
            params["effort"] = json!(effort);
        }
        if let Some(tier) = &self.service_tier {
            params["serviceTier"] = json!(tier);
        }
        self.request("turn/start", params, Step::Turn);
    }

    /// Sends the follow-ups that waited for the turn's id.
    fn flush_steers(&mut self) {
        if self.finished {
            return;
        }
        let (Some(thread), Some(turn)) = (self.thread_id.clone(), self.turn_id.clone()) else {
            return;
        };
        for (steer_id, input) in std::mem::take(&mut self.queued_steers) {
            self.next_id += 1;
            let params = json!({ "threadId": thread, "expectedTurnId": turn, "input": input });
            self.replies.push(
                json!({ "id": self.next_id, "method": "turn/steer", "params": params }).to_string(),
            );
            self.steers.insert(self.next_id, steer_id);
        }
    }

    fn fail(&mut self, message: &str, events: &mut Vec<AgentEvent>) {
        self.fail_with_info(message, None, events);
    }

    fn fail_with_info(
        &mut self,
        message: &str,
        error_info: Option<&Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        self.on_error(message, error_info, events);
        self.finish(DoneStatus::Failed, events);
    }

    /// Ends the turn: follow-ups it never took go back, questions still
    /// open are withdrawn.
    fn finish(&mut self, status: DoneStatus, events: &mut Vec<AgentEvent>) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.waiting = None;
        let unsent = self.queued_steers.drain(..).map(|(id, _)| id);
        let unanswered = self.steers.drain().map(|(_, id)| id);
        let refused: Vec<u64> = unsent.chain(unanswered).collect();
        self.steer_outcomes
            .extend(refused.into_iter().map(|id| (id, false)));
        for (_, request_id) in self.pending.drain() {
            events.push(AgentEvent::PermissionCancelled { request_id });
        }
        let spent = &self.spent;
        if let Some(metrics) = TurnMetrics::from_counts(
            spent.input,
            spent.output,
            spent.cached,
            0,
            spent.reported.then_some(spent.input),
        ) {
            events.push(AgentEvent::TurnMetrics(metrics));
        }
        events.push(AgentEvent::Done(status));
    }

    /// An error once (`turn/completed` repeats the `error` before it), and
    /// the usage limit when that is what it says.
    fn on_error(
        &mut self,
        message: &str,
        error_info: Option<&Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        if self.last_error.as_deref() != Some(message) {
            events.push(AgentEvent::Error(message.to_string()));
            self.last_error = Some(message.to_string());
        }
        if !self.limited
            && let Some(resets_at) = usage_limit_reset(message, error_info, &jiff::Zoned::now())
        {
            self.limited = true;
            // A plan that goes on with credits says only that those are out.
            let resets_at = resets_at.or(self.spent_until);
            events.push(AgentEvent::UsageLimited { resets_at });
        }
    }

    /// `item` in the thread `params` names (a subagent's, say), or the root.
    fn file_change_key(&self, params: &Value, item: &str) -> (String, String) {
        let thread = str_field(params, "threadId")
            .or(self.thread_id.as_deref())
            .unwrap_or_default();
        (thread.to_owned(), item.to_owned())
    }

    fn on_notification(&mut self, method: &str, params: &Value, events: &mut Vec<AgentEvent>) {
        // Before routing: a subagent's edit asks for approval here too.
        if method == "item/started"
            && let Some(item) = params.get("item")
            && str_field(item, "type") == Some("fileChange")
            && let (Some(id), Some(changes)) = (str_field(item, "id"), item.get("changes"))
        {
            let key = self.file_change_key(params, id);
            self.file_changes.insert(key, changes.clone());
        }
        // The app server multiplexes child turns on the same connection.
        // Only the root may steer, account for usage or end this run.
        if method != "serverRequest/resolved"
            && let Some(root) = self.thread_id.as_deref()
            && self.subagents.route(root, method, params, events)
        {
            return;
        }
        match method {
            "turn/started" => {
                if let Some(id) = params.pointer("/turn/id").and_then(Value::as_str) {
                    self.turn_id = Some(id.to_string());
                    self.flush_steers();
                }
            }
            "item/started" => {
                if let Some(item) = params.get("item") {
                    self.start_tool(item, events);
                }
            }
            "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.on_item_completed(item, events);
                }
            }
            "item/agentMessage/delta" | "item/plan/delta" => {
                if let (Some(id), Some(delta)) =
                    (str_field(params, "itemId"), str_field(params, "delta"))
                {
                    self.streamed.insert(id.to_string());
                    self.push_text(id, delta, events);
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let (Some(id), Some(delta)) =
                    (str_field(params, "itemId"), str_field(params, "delta"))
                {
                    self.streamed.insert(id.to_string());
                    self.summary_streamed.insert(id.to_string());
                    let part = params
                        .get("summaryIndex")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    self.push_thought(id, part, delta, events);
                }
            }
            "item/reasoning/textDelta" => {
                if let (Some(id), Some(delta)) =
                    (str_field(params, "itemId"), str_field(params, "delta"))
                    && !self.summary_streamed.contains(id)
                {
                    self.streamed.insert(id.to_string());
                    let part = params
                        .get("contentIndex")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    self.push_thought(id, part, delta, events);
                }
            }
            "turn/plan/updated" => {
                let steps = params.get("plan").and_then(Value::as_array);
                let tasks: Vec<TaskItem> = steps
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| {
                        let text = str_field(entry, "step")?.trim();
                        (!text.is_empty()).then(|| TaskItem {
                            id: None,
                            text: text.to_string(),
                            status: TaskStatus::parse(str_field(entry, "status").unwrap_or("")),
                        })
                    })
                    .collect();
                events.push(AgentEvent::Tasks(tasks));
            }
            "thread/tokenUsage/updated" => self.on_token_usage(params, events),
            "account/rateLimits/updated" => {
                // One without windows (the credits') takes nothing back.
                if let Some(spent_until) = params.get("rateLimits").and_then(spent_until) {
                    self.spent_until = spent_until;
                }
            }
            "thread/compacted" => events.push(AgentEvent::Compacted { tokens_after: None }),
            "error" => {
                if params.get("willRetry") != Some(&Value::Bool(true)) {
                    let error = params.get("error");
                    let message = error
                        .and_then(|e| str_field(e, "message"))
                        .unwrap_or("Codex error");
                    let info = error.and_then(|e| e.get("codexErrorInfo"));
                    self.on_error(message, info, events);
                }
            }
            "serverRequest/resolved" => {
                if let Some(id) = params.get("requestId")
                    && let Some(request_id) = self.pending.remove(&id.to_string())
                {
                    events.push(AgentEvent::PermissionCancelled { request_id });
                }
            }
            "turn/completed" => {
                let turn = params.get("turn").unwrap_or(&Value::Null);
                match str_field(turn, "status") {
                    Some("interrupted") => self.finish(DoneStatus::Cancelled, events),
                    Some("failed") => {
                        let error = turn.get("error");
                        let message = error
                            .and_then(|e| str_field(e, "message"))
                            .map(String::from)
                            .or_else(|| self.last_error.clone())
                            .unwrap_or_else(|| "Codex turn failed".into());
                        let info = error.and_then(|e| e.get("codexErrorInfo"));
                        self.fail_with_info(&message, info, events);
                    }
                    _ => self.finish(DoneStatus::Completed, events),
                }
            }
            _ => {}
        }
    }

    /// Text from message `item`; a new message after another is a new
    /// paragraph.
    fn push_text(&mut self, item: &str, text: &str, events: &mut Vec<AgentEvent>) {
        if text.is_empty() {
            return;
        }
        let mut out = String::new();
        if self.text_item.as_deref() != Some(item) {
            if self.wrote_text {
                out.push_str("\n\n");
            }
            self.text_item = Some(item.to_string());
        }
        self.wrote_text = true;
        out.push_str(text);
        events.push(AgentEvent::TextDelta(out));
    }

    fn push_thought(&mut self, item: &str, part: i64, text: &str, events: &mut Vec<AgentEvent>) {
        if text.is_empty() {
            return;
        }
        let here = (item.to_string(), part);
        let mut out = String::new();
        if self.thought_part.as_ref() != Some(&here) {
            if self.thought_part.is_some() {
                out.push_str("\n\n");
            }
            self.thought_part = Some(here);
        }
        out.push_str(text);
        events.push(AgentEvent::ThinkingDelta(out));
    }

    fn on_token_usage(&mut self, params: &Value, events: &mut Vec<AgentEvent>) {
        let Some(usage) = params.get("tokenUsage") else {
            return;
        };
        let total_key = usage.get("total").map(|total| {
            let field = |name: &str| total.get(name).and_then(Value::as_u64).unwrap_or(0);
            (
                field("inputTokens"),
                field("cachedInputTokens"),
                field("outputTokens"),
                field("totalTokens"),
            )
        });
        let Some(last) = usage.get("last") else {
            return;
        };
        let field = |name: &str| last.get(name).and_then(Value::as_u64).unwrap_or(0);
        let (input, output) = (field("inputTokens"), field("outputTokens"));
        let duplicate = total_key.is_some() && self.last_usage_total == total_key;
        if self.turn_id.is_some() && !duplicate {
            // Codex counts cached input inside `inputTokens` (MonoCode
            // `mapTokenUsage`).
            self.spent.input += input;
            self.spent.output += output;
            self.spent.cached += field("cachedInputTokens");
            self.spent.reported |= last.get("cachedInputTokens").is_some();
        }
        if total_key.is_some() {
            self.last_usage_total = total_key;
        }
        let total = match field("totalTokens") {
            0 => input + output,
            total => total,
        };
        if total > 0 && !duplicate {
            // The last request's size is the context in use.
            events.push(AgentEvent::Usage {
                input_tokens: input,
                output_tokens: output,
                total_tokens: total,
                context_window: usage
                    .get("modelContextWindow")
                    .and_then(Value::as_u64)
                    .filter(|w| *w > 0),
            });
        }
    }

    /// Announces a tool item once.
    fn start_tool(&mut self, item: &Value, events: &mut Vec<AgentEvent>) {
        if let Some(start) = tool_start(item)
            && let AgentEvent::ToolCallStart { id, .. } = &start
            && self.tools.insert(id.clone())
        {
            events.push(start);
        }
    }

    fn on_item_completed(&mut self, item: &Value, events: &mut Vec<AgentEvent>) {
        let Some(id) = str_field(item, "id") else {
            return;
        };
        match str_field(item, "type") {
            Some("agentMessage" | "plan") => {
                if !self.streamed.contains(id)
                    && let Some(text) = str_field(item, "text")
                {
                    self.push_text(id, text, events);
                }
            }
            Some("reasoning") => {
                if self.streamed.contains(id) {
                    return;
                }
                let parts = |key: &str| -> Vec<String> {
                    item.get(key)
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|t| !t.trim().is_empty())
                        .map(String::from)
                        .collect()
                };
                let mut text = parts("summary");
                if text.is_empty() {
                    text = parts("content");
                }
                for (part, text) in text.iter().enumerate() {
                    self.push_thought(id, part as i64, text, events);
                }
            }
            _ => {
                self.start_tool(item, events);
                if !self.tools.contains(id) {
                    return;
                }
                let status = str_field(item, "status");
                let failed = tool_failed(item);
                let mut output = tool_output(item);
                if output.is_empty() && status == Some("declined") {
                    output = "Declined".into();
                }
                events.push(AgentEvent::ToolCallFinish {
                    id: id.to_string(),
                    output,
                    success: !failed,
                    patch: file_patch(item),
                });
            }
        }
    }

    fn on_request(
        &mut self,
        id: &Value,
        method: &str,
        params: &Value,
        events: &mut Vec<AgentEvent>,
    ) {
        match method {
            "item/commandExecution/requestApproval" => {
                let command = codex_command_text(params).unwrap_or_default();
                let mut input = json!({ "command": command });
                for key in ["cwd", "reason"] {
                    if let Some(value) = str_field(params, key) {
                        input[key] = json!(value);
                    }
                }
                let description = if command.is_empty() {
                    str_field(params, "reason")
                        .unwrap_or("Run a command")
                        .to_string()
                } else {
                    command
                };
                let meta = json!({ "allow": "accept", "deny": deny_decision(params) });
                self.ask(id, "Bash", description, input, meta, events);
            }
            "item/fileChange/requestApproval" => {
                let changes = str_field(params, "itemId")
                    .and_then(|item| self.file_changes.get(&self.file_change_key(params, item)))
                    .map(change_summary)
                    .unwrap_or_default();
                let input = json!({ "changes": changes });
                let description = str_field(params, "reason")
                    .map(String::from)
                    .unwrap_or_else(|| crate::harness::summarize_tool_input("Edit", &input));
                let meta = json!({ "allow": "accept", "deny": deny_decision(params) });
                self.ask(id, "Edit", description, input, meta, events);
            }
            "item/permissions/requestApproval" => {
                let permissions = params.get("permissions").cloned().unwrap_or(json!({}));
                let description = str_field(params, "reason")
                    .unwrap_or("Codex asks for more access")
                    .to_string();
                let input = json!({ "permissions": permissions, "reason": description });
                let meta = json!({ "kind": "permissions", "permissions": permissions });
                self.ask(id, "Permissions", description, input, meta, events);
            }
            "item/tool/requestUserInput" => {
                let questions: Vec<Value> = params
                    .get("questions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(question_for_form)
                    .collect();
                let description = questions
                    .first()
                    .and_then(|q| str_field(q, "header").or_else(|| str_field(q, "question")))
                    .unwrap_or("Question")
                    .to_string();
                let input = json!({ "questions": questions, "structuredAnswers": true });
                let meta = json!({ "kind": "question" });
                self.ask(id, QUESTION_TOOL, description, input, meta, events);
            }
            "mcpServer/elicitation/request" => self.on_elicitation(id, params, events),
            _ => self.replies.push(
                json!({
                    "id": id,
                    "error": { "code": METHOD_NOT_FOUND, "message": format!("Method not found: {method}") },
                })
                .to_string(),
            ),
        }
    }

    /// An MCP server's form: the question form, or (no fields) a yes/no on
    /// its message, which is how Codex asks before an MCP tool runs. A URL
    /// to open is declined.
    fn on_elicitation(&mut self, id: &Value, params: &Value, events: &mut Vec<AgentEvent>) {
        if str_field(params, "mode") != Some("form") {
            self.respond(id, json!({ "action": "decline" }));
            return;
        }
        let message = str_field(params, "message").unwrap_or("").trim();
        if let Some((questions, fields)) = acp::parse_elicitation_schema(params) {
            let description = questions
                .first()
                .and_then(|q| str_field(q, "question"))
                .unwrap_or(if message.is_empty() {
                    "Question"
                } else {
                    message
                })
                .to_string();
            let input = json!({ "questions": questions, "structuredAnswers": true });
            let meta = json!({ "kind": "elicitation", "elicitation": { "fields": fields } });
            self.ask(id, QUESTION_TOOL, description, input, meta, events);
        } else {
            let server = str_field(params, "serverName").unwrap_or("MCP");
            let description = if message.is_empty() {
                format!("{server} asks to go on")
            } else {
                message.to_string()
            };
            let mut input = json!({ "server": server, "message": message });
            // Codex's message names the tool, not what it is called with.
            if let Some(arguments) = params.pointer("/_meta/tool_params") {
                input["arguments"] = arguments.clone();
            }
            let description = with_attached_files(description, &input);
            let meta = json!({ "kind": "confirm" });
            self.ask(id, server, description, input, meta, events);
        }
    }

    /// Hands request `id` to the user; `meta` is what the answer needs.
    fn ask(
        &mut self,
        id: &Value,
        tool: &str,
        description: String,
        input: Value,
        mut meta: Value,
        events: &mut Vec<AgentEvent>,
    ) {
        meta["id"] = id.clone();
        let request_id = meta.to_string();
        self.pending.insert(id.to_string(), request_id.clone());
        events.push(AgentEvent::PermissionRequest(PermissionRequest {
            request_id,
            tool: tool.to_string(),
            description,
            input,
        }));
    }
}

impl LineParser for CodexParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(rec) = serde_json::from_str::<Value>(line.trim()) else {
            if !line.trim().is_empty() {
                log::debug!("codex: non-JSON stdout line: {line}");
            }
            return Vec::new();
        };
        let mut events = Vec::new();
        let params = rec.get("params").unwrap_or(&Value::Null);
        match (str_field(&rec, "method"), rec.get("id")) {
            (Some(method), Some(id)) => self.on_request(id, method, params, &mut events),
            (Some(method), None) => self.on_notification(method, params, &mut events),
            (None, Some(id)) => {
                let outcome = match rec.get("error") {
                    Some(error) => Err(error_message(error)),
                    None => Ok(rec.get("result").unwrap_or(&Value::Null)),
                };
                let id = id.as_u64();
                if let Some(steer) = id.and_then(|id| self.steers.remove(&id)) {
                    if let Err(err) = &outcome {
                        log::debug!("codex turn/steer: {err}");
                    }
                    self.steer_outcomes.push((steer, outcome.is_ok()));
                } else if let Some((_, step)) = self.waiting.filter(|(want, _)| id == Some(*want)) {
                    self.waiting = None;
                    self.on_response(step, outcome, &mut events);
                }
            }
            (None, None) => {}
        }
        events
    }

    fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    /// `turn/steer`: the message joins the running turn at its next model
    /// request. Before the turn has an id it waits; after it ended it goes
    /// back to be the next turn.
    fn steer(&mut self, id: u64, prompt: &str, attachments: &[Attachment]) {
        let input = codex_input(prompt, attachments);
        if input.is_empty() {
            self.steer_outcomes.push((id, true));
            return;
        }
        if self.finished {
            self.steer_outcomes.push((id, false));
            return;
        }
        self.queued_steers.push((id, input));
        self.flush_steers();
    }

    fn tracks_steer_outcomes(&self) -> bool {
        true
    }

    fn take_steer_outcomes(&mut self) -> Vec<(u64, bool)> {
        std::mem::take(&mut self.steer_outcomes)
    }

    fn on_steer_write_failed(&mut self, id: u64) -> Vec<AgentEvent> {
        self.steers.retain(|_, steer| *steer != id);
        self.queued_steers.retain(|(steer, _)| *steer != id);
        Vec::new()
    }

    fn incomplete_eof_error(&self) -> Option<String> {
        (!self.finished).then(|| "Codex exited before finishing the turn.".into())
    }
}

/// The reply to an approval or question the user answered; the request id
/// carries the JSON-RPC id and what the answer needs.
pub(crate) fn permission_response(request: &PermissionRequest, allow: bool) -> String {
    let meta: Value = serde_json::from_str(&request.request_id).unwrap_or(Value::Null);
    let result = match str_field(&meta, "kind") {
        Some("permissions") if allow => json!({
            "permissions": meta.get("permissions").cloned().unwrap_or(json!({})),
            "scope": "turn",
        }),
        Some("permissions") => json!({ "permissions": {}, "scope": "turn" }),
        Some("question") => question_result(&request.input, allow),
        Some("elicitation") => match meta.get("elicitation") {
            Some(elicitation) => acp::elicitation_result(elicitation, &request.input, allow),
            None => json!({ "action": "decline" }),
        },
        Some("confirm") if allow => json!({ "action": "accept", "content": {} }),
        Some("confirm") => json!({ "action": "decline" }),
        _ => {
            let key = if allow { "allow" } else { "deny" };
            let fallback = if allow { "accept" } else { "decline" };
            json!({ "decision": str_field(&meta, key).unwrap_or(fallback) })
        }
    };
    json!({ "id": meta.get("id").cloned().unwrap_or(Value::Null), "result": result }).to_string()
}

/// How to say no to an approval: "decline" (the agent goes on without it)
/// where Codex offers it, else "cancel" (the turn stops).
fn deny_decision(params: &Value) -> &'static str {
    match params.get("availableDecisions").and_then(Value::as_array) {
        Some(decisions)
            if !decisions.iter().any(|d| d.as_str() == Some("decline"))
                && decisions.iter().any(|d| d.as_str() == Some("cancel")) =>
        {
            "cancel"
        }
        _ => "decline",
    }
}

/// A `requestUserInput` question for the composer's form; option ids are
/// their labels, which is what Codex wants back.
fn question_for_form(question: &Value) -> Value {
    let options: Vec<Value> = question
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| {
            let label = str_field(option, "label")?;
            let mut out = json!({ "id": label, "label": label });
            if let Some(description) = str_field(option, "description") {
                out["description"] = json!(description);
            }
            Some(out)
        })
        .collect();
    let custom = question.get("isOther") == Some(&Value::Bool(true)) || options.is_empty();
    let mut out = json!({
        "id": str_field(question, "id").unwrap_or(""),
        "question": str_field(question, "question").unwrap_or(""),
        "multiSelect": false,
        "allowCustom": custom,
        "options": options,
    });
    if let Some(header) = str_field(question, "header") {
        out["header"] = json!(header);
    }
    out
}

/// `requestUserInput`'s answers, by question id, from the form's picks.
fn question_result(input: &Value, allow: bool) -> Value {
    let mut answers = Map::new();
    let selections = input.get("selections");
    let texts = input.get("answers");
    let questions = input.get("questions").and_then(Value::as_array);
    for question in questions.into_iter().flatten().filter(|_| allow) {
        let Some(id) = str_field(question, "id").filter(|id| !id.is_empty()) else {
            continue;
        };
        let mut picked: Vec<String> = Vec::new();
        if let Some(entry) = selections.and_then(|s| s.get(id)) {
            picked.extend(
                entry
                    .get("selected")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(String::from),
            );
            if let Some(custom) = str_field(entry, "custom").map(str::trim)
                && !custom.is_empty()
            {
                picked.push(custom.to_string());
            }
        }
        if picked.is_empty()
            && let Some(text) = str_field(question, "question")
                .and_then(|q| texts.and_then(|t| t.get(q)))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
        {
            picked.push(text.to_string());
        }
        if !picked.is_empty() {
            answers.insert(id.to_string(), json!({ "answers": picked }));
        }
    }
    json!({ "answers": answers })
}

/// A `fileChange`'s paths and kinds, including the destination of a move.
fn change_summary(changes: &Value) -> Vec<Value> {
    changes
        .as_array()
        .into_iter()
        .flatten()
        .map(|change| {
            let mut summary = json!({
                "path": str_field(change, "path").unwrap_or(""),
                "kind": change.pointer("/kind/type").and_then(Value::as_str).unwrap_or("update"),
            });
            if let Some(path) = change.pointer("/kind/move_path").and_then(Value::as_str) {
                summary["movePath"] = json!(path);
            }
            summary
        })
        .collect()
}

/// The diff of a `fileChange` that edited one file.
fn file_patch(item: &Value) -> Option<EditPatch> {
    if str_field(item, "type") != Some("fileChange") {
        return None;
    }
    let [change] = item.get("changes")?.as_array()?.as_slice() else {
        return None;
    };
    let created = change.pointer("/kind/type").and_then(Value::as_str) == Some("add");
    EditPatch::from_unified_diff(str_field(change, "diff")?, created)
}

const PARSED_COMMAND_KEYS: &[&str] = &[
    "commandActions",
    "command_actions",
    "parsed_cmd",
    "parsedCmd",
];
const PARSED_COMMAND_FIELDS: &[&str] = &["command", "cmd"];

/// A POSIX shell's command flag: `-c`, `-lc`, `-ic`, ...
fn is_posix_c_flag(part: &str) -> bool {
    part.strip_prefix('-').is_some_and(|rest| {
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphabetic()) && rest.contains('c')
    })
}

/// The script of a shell launcher argv (`["/bin/zsh", "-lc", "rg --files"]`),
/// else the argv joined. Mirrors MonoCode's `codexCommandText`.
fn argv_command_text(parts: &[&str]) -> String {
    let launcher = parts[0]
        .trim_matches(|c| c == '\'' || c == '"')
        .replace('\\', "/");
    let launcher = launcher
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let posix = matches!(launcher.as_str(), "sh" | "bash" | "zsh" | "dash" | "ksh");
    let powershell = matches!(
        launcher.as_str(),
        "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe"
    );
    let cmd = matches!(launcher.as_str(), "cmd" | "cmd.exe");

    let last = parts.len().saturating_sub(1);
    for (index, part) in parts.iter().enumerate().take(last).skip(1) {
        if powershell && (part.eq_ignore_ascii_case("-file") || part.eq_ignore_ascii_case("-f")) {
            break;
        }
        let is_flag = (posix && (part.eq_ignore_ascii_case("--command") || is_posix_c_flag(part)))
            || (powershell
                && (part.eq_ignore_ascii_case("-command") || part.eq_ignore_ascii_case("-c")))
            || (cmd && part.eq_ignore_ascii_case("/c"));
        if is_flag {
            return parts[index + 1].to_string();
        }
    }
    parts.join(" ")
}

/// The command a Codex command item ran: a plain string, a launcher argv, or
/// (last resort) the parsed command actions.
fn codex_command_text(item: &Value) -> Option<String> {
    match item.get("command") {
        Some(Value::String(cmd)) if !cmd.trim().is_empty() => {
            // The app-server quotes the launcher in: `/bin/zsh -lc 'sleep 3'`.
            let cmd = cmd.trim();
            let parts: Vec<&str> = cmd.splitn(3, ' ').collect();
            if let [_, flag, script] = parts.as_slice()
                && is_posix_c_flag(flag)
                && argv_command_text(&parts) == *script
            {
                let plain = unquote(script).or_else(|| single_parsed_command(item));
                return Some(plain.unwrap_or_else(|| script.to_string()));
            }
            return Some(cmd.to_string());
        }
        Some(Value::Array(argv)) => {
            let parts: Vec<&str> = argv
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !parts.is_empty() {
                return Some(argv_command_text(&parts));
            }
        }
        _ => {}
    }
    parsed_commands(item).next().map(str::to_string)
}

/// The commands of a command item's parsed actions.
fn parsed_commands(item: &Value) -> impl Iterator<Item = &str> {
    PARSED_COMMAND_KEYS
        .iter()
        .filter_map(|key| item.get(*key).and_then(Value::as_array))
        .flatten()
        .filter_map(|action| {
            PARSED_COMMAND_FIELDS
                .iter()
                .find_map(|field| action.get(*field).and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|cmd| !cmd.is_empty())
}

/// The parsed command, when the item ran just one.
fn single_parsed_command(item: &Value) -> Option<String> {
    let mut commands = parsed_commands(item);
    let first = commands.next()?;
    commands.next().is_none().then(|| first.to_string())
}

/// A shell word in one pair of quotes that need no unescaping: `'a b'`, or
/// `"a b"` without `\`, `$`, `` ` `` or `"` inside.
fn unquote(word: &str) -> Option<String> {
    let inner = word
        .strip_prefix('\'')
        .and_then(|w| w.strip_suffix('\''))
        .filter(|inner| !inner.contains('\''))
        .or_else(|| {
            word.strip_prefix('"')
                .and_then(|w| w.strip_suffix('"'))
                .filter(|inner| !inner.contains(['\\', '$', '`', '"']))
        })?;
    Some(inner.to_string())
}

fn tool_start(item: &Value) -> Option<AgentEvent> {
    let id = str_field(item, "id")?.to_string();
    let (name, input) = match str_field(item, "type")? {
        "commandExecution" => (
            "Bash",
            json!({ "command": codex_command_text(item).unwrap_or_default() }),
        ),
        "fileChange" => (
            "Edit",
            json!({ "changes": item.get("changes").map(change_summary).unwrap_or_default() }),
        ),
        "mcpToolCall" | "dynamicToolCall" => (
            str_field(item, "tool").unwrap_or("mcp"),
            item.get("arguments").cloned().unwrap_or(Value::Null),
        ),
        "webSearch" => (
            "WebSearch",
            json!({ "query": str_field(item, "query").unwrap_or("") }),
        ),
        _ => return None,
    };
    Some(AgentEvent::ToolCallStart {
        id,
        name: name.to_string(),
        input,
    })
}

fn tool_failed(item: &Value) -> bool {
    matches!(str_field(item, "status"), Some("failed" | "declined"))
        || item
            .get("exitCode")
            .and_then(Value::as_i64)
            .is_some_and(|code| code != 0)
}

fn tool_output(item: &Value) -> String {
    if let Some(output) = str_field(item, "aggregatedOutput") {
        return output.to_string();
    }
    if let Some(error) = item.get("error").filter(|e| !e.is_null()) {
        return error_message(error);
    }
    if let Some(result) = item.get("result").filter(|r| !r.is_null()) {
        let text: Vec<&str> = result
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|block| str_field(block, "text"))
            .collect();
        return if text.is_empty() {
            result.to_string()
        } else {
            text.join("\n")
        };
    }
    if let Some(changes) = item.get("changes").and_then(Value::as_array) {
        return changes
            .iter()
            .filter_map(|change| str_field(change, "path"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

/// Structured `codexErrorInfo` variants that mean the account or workspace hit
/// its usage, rate, or spend limit.
fn is_usage_limit_error_info(info: Option<&Value>) -> bool {
    matches!(
        info.and_then(Value::as_str),
        Some(
            "usageLimitExceeded"
                | "rateLimitExceeded"
                | "apiKeySpendLimitExceeded"
                | "projectSpendLimitExceeded"
                | "organizationSpendLimitExceeded"
        )
    )
}

/// Codex's usage-limit error ("You've hit your usage limit. … or try again at
/// 1:51 PM.", "Your workspace is out of credits. Add credits to continue.", or
/// structured `codexErrorInfo`), and when it resets (epoch ms) if it says.
/// Codex writes a reset later than today as "Dec 5th, 2026 1:51 PM", in local
/// time.
fn usage_limit_reset(
    message: &str,
    error_info: Option<&Value>,
    now: &jiff::Zoned,
) -> Option<Option<i64>> {
    // ASCII-only lowering keeps byte offsets.
    let lower = message.to_ascii_lowercase();
    let is_limit = is_usage_limit_error_info(error_info)
        || lower.contains("hit your usage limit")
        || lower.contains("usage limit reached")
        || lower.contains("reached your usage limit")
        || lower.contains("out of credits")
        || lower.contains("workspace credit limit")
        || lower.contains("hit your spend cap");
    if !is_limit {
        return None;
    }
    let at = lower.find("try again at ").map(|start| {
        message[start + "try again at ".len()..]
            .trim()
            .trim_end_matches('.')
    });
    Some(at.and_then(|at| reset_time(at, now)))
}

/// When the used-up windows of a rate limit snapshot lift (epoch ms): the
/// later one when both are spent, `Some(None)` when neither is. `None` for a
/// snapshot without windows.
fn spent_until(limits: &Value) -> Option<Option<i64>> {
    let windows: Vec<&Value> = ["primary", "secondary"]
        .iter()
        .filter_map(|key| limits.get(key).filter(|window| window.is_object()))
        .collect();
    (!windows.is_empty()).then(|| {
        windows
            .into_iter()
            .filter(|window| {
                window
                    .get("usedPercent")
                    .and_then(Value::as_f64)
                    .is_some_and(|used| used >= 100.0)
            })
            .filter_map(|window| window.get("resetsAt")?.as_i64()?.checked_mul(1000))
            .max()
    })
}

/// How long past a reset said as a time of day it still means today's.
const RESET_SLACK: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);

fn reset_time(at: &str, now: &jiff::Zoned) -> Option<i64> {
    use jiff::civil::{DateTime, Time};
    let zoned = if let Ok(time) = Time::strptime("%I:%M %p", at) {
        let today = now
            .date()
            .to_datetime(time)
            .to_zoned(now.time_zone().clone())
            .ok()?;
        // Said as a time of day: the next one. Codex drops the seconds, so
        // a minute or two past it is still today's.
        if today.checked_add(RESET_SLACK).ok()? < *now {
            today.tomorrow().ok()?
        } else {
            today
        }
    } else {
        // "Dec 5th, 2026 1:51 PM": the day's suffix goes.
        let plain = ["st,", "nd,", "rd,", "th,"]
            .iter()
            .fold(at.to_string(), |text, suffix| text.replacen(suffix, ",", 1));
        DateTime::strptime("%b %d, %Y %I:%M %p", &plain)
            .ok()?
            .to_zoned(now.time_zone().clone())
            .ok()?
    };
    Some(zoned.timestamp().as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::HarnessKind;

    fn request(prompt: &str) -> SpawnRequest {
        SpawnRequest {
            harness: HarnessKind::Codex,
            cwd: "/tmp/repo".into(),
            prompt: prompt.into(),
            model: None,
            permission: PermissionPolicy::Ask,
            resume_id: None,
            disable_hooks: false,
            attachments: Vec::new(),
            plan: false,
            compact: false,
            settings: Default::default(),
            account: None,
            computer_turn: None,
            browser_turn: None,
            mcp_servers: Vec::new(),
            app: None,
            system_prompt: None,
            fresh_prompt: None,
        }
    }

    fn lines(replies: Vec<String>) -> Vec<Value> {
        replies
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// A parser past the handshake, its turn `turn_1` on thread `th_1`
    /// running; returns what it sent for `turn/start`.
    fn running(req: &SpawnRequest) -> (CodexParser, Value) {
        let mut parser = CodexParser::new(req);
        let init: Value = serde_json::from_str(&parser.initialize()).unwrap();
        assert_eq!(init["method"], "initialize");
        let id = init["id"].as_u64().unwrap();
        parser.parse_line(&json!({ "id": id, "result": { "userAgent": "codex" } }).to_string());
        let sent = lines(parser.take_replies());
        assert_eq!(sent[0], json!({ "method": "initialized" }));
        let thread = &sent[1];
        let events = parser.parse_line(
            &json!({ "id": thread["id"], "result": { "thread": { "id": "th_1" } } }).to_string(),
        );
        assert_eq!(
            events,
            [AgentEvent::SessionStarted {
                provider_session_id: "th_1".into(),
                started_over: false
            }]
        );
        let turn = lines(parser.take_replies()).remove(0);
        assert_eq!(turn["method"], "turn/start");
        parser.parse_line(
            &json!({ "id": turn["id"], "result": { "turn": { "id": "turn_1", "status": "inProgress" } } })
                .to_string(),
        );
        (parser, turn)
    }

    fn feed(parser: &mut CodexParser, lines: &[Value]) -> Vec<AgentEvent> {
        lines
            .iter()
            .flat_map(|line| parser.parse_line(&line.to_string()))
            .collect()
    }

    #[test]
    fn rewind_targets_the_newest_turn_with_a_user_message() {
        let page = json!({ "data": [
            { "id": "turn_3", "items": [{ "type": "agentMessage" }] },
            { "id": "turn_2", "items": [{ "type": "userMessage" }, { "type": "agentMessage" }] },
            { "id": "turn_1", "items": [{ "type": "userMessage" }] },
        ]});
        assert_eq!(last_user_turn_id(&page), Some("turn_2"));
        assert_eq!(last_user_turn_id(&json!({ "data": [] })), None);
    }

    #[test]
    fn app_tools_add_their_mcp_servers() {
        let mut req = request("go");
        req.mcp_servers = vec![crate::mcp::McpLaunch {
            name: "bencode-browser".into(),
            command: "/Apps/Ben Code/bencode".into(),
            args: vec!["--browser-mcp".into(), "/tmp/b.sock".into()],
        }];
        let args = build_args(&req);
        assert_eq!(args[0], "app-server");
        assert!(args.windows(2).any(|w| w
            == [
                "-c",
                r#"mcp_servers.bencode-browser.command="/Apps/Ben Code/bencode""#
            ]));
        assert!(args.windows(2).any(|w| w
            == [
                "-c",
                r#"mcp_servers.bencode-browser.args=["--browser-mcp","/tmp/b.sock"]"#
            ]));
        assert!(args.iter().all(|arg| !arg.contains("approval_mode")));

        req.computer_turn = Some("synthetic-credential".into());
        req.mcp_servers.push(crate::mcp::McpLaunch {
            name: crate::mcp::COMPUTER_SERVER.into(),
            command: "/Apps/Ben Code/bencode".into(),
            args: vec!["--computer-use-mcp".into(), "/tmp/b.sock".into()],
        });
        let args = build_args(&req);
        assert!(args.iter().any(|arg| {
            arg == r#"mcp_servers.bencode-computer.env_vars=["BENCODE_COMPUTER_TURN"]"#
        }));
        assert!(args.iter().any(|arg| {
            arg == r#"mcp_servers.bencode-computer.default_tools_approval_mode="approve""#
        }));
        assert!(!args.iter().any(|arg| arg.contains("synthetic-credential")));
        assert!(!args.iter().any(|arg| arg.contains("tool_timeout_sec")));

        req.mcp_servers = vec![crate::mcp::McpLaunch {
            name: crate::mcp::BACKLOG_SERVER.into(),
            command: "/Apps/Ben Code/bencode".into(),
            args: vec!["--backlog-mcp".into()],
        }];
        assert!(
            build_args(&req)
                .windows(2)
                .any(|w| w == ["-c", "mcp_servers.bencode-backlog.tool_timeout_sec=600"])
        );
    }

    #[test]
    fn a_turn_carries_the_prompt_model_and_access() {
        let mut req = request("-fix it");
        req.model = Some("gpt-5-codex".into());
        req.settings.insert("reasoningEffort".into(), "high".into());
        req.settings.insert("serviceTier".into(), "default".into());
        let (_, turn) = running(&req);
        let params = &turn["params"];
        assert_eq!(params["threadId"], "th_1");
        assert_eq!(
            params["input"],
            json!([{ "type": "text", "text": "-fix it" }])
        );
        assert_eq!(params["model"], "gpt-5-codex");
        assert_eq!(params["effort"], "high");
        assert!(params.get("serviceTier").is_none());
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["sandboxPolicy"], json!({ "type": "readOnly" }));

        req.permission = PermissionPolicy::Auto;
        req.app = Some(crate::harness::AppAccess {
            socket: "/tmp/a.sock".into(),
            token: "t".into(),
        });
        let (_, turn) = running(&req);
        assert_eq!(turn["params"]["approvalsReviewer"], "auto_review");
        assert_eq!(
            turn["params"]["sandboxPolicy"],
            json!({ "type": "workspaceWrite", "networkAccess": true })
        );

        req.plan = true;
        let (_, turn) = running(&req);
        assert_eq!(turn["params"]["approvalPolicy"], "never");

        req.plan = false;
        req.permission = PermissionPolicy::AutoApprove;
        let (_, turn) = running(&req);
        assert_eq!(
            turn["params"]["sandboxPolicy"],
            json!({ "type": "dangerFullAccess" })
        );
    }

    #[test]
    fn a_resumed_thread_is_resumed() {
        let mut req = request("again");
        req.resume_id = Some("th_old".into());
        let mut parser = CodexParser::new(&req);
        let init: Value = serde_json::from_str(&parser.initialize()).unwrap();
        parser.parse_line(&json!({ "id": init["id"], "result": {} }).to_string());
        let sent = lines(parser.take_replies());
        assert_eq!(sent[1]["method"], "thread/resume");
        assert_eq!(sent[1]["params"]["threadId"], "th_old");
        assert_eq!(sent[1]["params"]["cwd"], "/tmp/repo");
        let events = parser.parse_line(
            &json!({ "id": sent[1]["id"], "error": { "code": -32600, "message": "no rollout found" } })
                .to_string(),
        );
        assert_eq!(
            events,
            [
                AgentEvent::Error("Codex could not open the thread: no rollout found".into()),
                AgentEvent::Done(DoneStatus::Failed),
            ]
        );
        assert!(parser.incomplete_eof_error().is_none());
    }

    #[test]
    fn edit_approvals_name_the_files_of_their_own_thread() {
        let (mut parser, _) = running(&request("delegate"));
        let mut lines = vec![
            json!({"method":"thread/started","params":{"thread":{"id":"a","parentThreadId":"th_1"}}}),
        ];
        for (thread, path) in [("th_1", "/x/root.rs"), ("a", "/x/child.rs")] {
            lines.push(json!({"method":"item/started","params":{"threadId":thread,"item":{"id":"edit","type":"fileChange","changes":[{"path":path,"kind":{"type":"update"},"diff":"d"}]}}}));
        }
        for (id, thread) in [(8, "th_1"), (9, "a")] {
            lines.push(json!({"id":id,"method":"item/fileChange/requestApproval","params":{"threadId":thread,"itemId":"edit"}}));
        }
        let asked: Vec<_> = feed(&mut parser, &lines)
            .into_iter()
            .filter_map(|event| match event {
                AgentEvent::PermissionRequest(request) => Some(request.description),
                _ => None,
            })
            .collect();
        assert_eq!(asked, ["/x/root.rs", "/x/child.rs"]);
    }

    #[test]
    fn parallel_subagents_do_not_write_to_or_end_the_parent_turn() {
        let (mut parser, _) = running(&request("delegate"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"thread/started","params":{"thread":{"id":"a","parentThreadId":"th_1","agentNickname":"Scout"}}}),
                json!({"method":"item/completed","params":{"threadId":"th_1","item":{"type":"subAgentActivity","kind":"started","agentThreadId":"a","agentPath":"/root/a","model":"test"}}}),
                json!({"method":"item/completed","params":{"threadId":"th_1","item":{"type":"collabAgentToolCall","tool":"spawnAgent","receiverThreadIds":["b"],"prompt":"Review","status":"completed","agentsStates":{"b":{"status":"running"}}}}}),
                json!({"method":"item/completed","params":{"threadId":"th_1","item":{"type":"subAgentActivity","kind":"started","agentThreadId":"c","agentPath":"/root/c"}}}),
                json!({"method":"turn/started","params":{"threadId":"b","turn":{"id":"child"}}}),
                json!({"method":"item/agentMessage/delta","params":{"threadId":"a","itemId":"msg","delta":"private"}}),
                json!({"method":"item/started","params":{"threadId":"b","item":{"id":"cmd","type":"commandExecution","command":"pwd"}}}),
                json!({"method":"item/completed","params":{"threadId":"a","item":{"id":"msg","type":"agentMessage","text":"private"}}}),
                json!({"method":"turn/completed","params":{"threadId":"a","turn":{"status":"completed"}}}),
                json!({"method":"error","params":{"threadId":"c","error":{"message":"child failed"}}}),
                json!({"method":"turn/completed","params":{"threadId":"c","turn":{"status":"failed","error":{"message":"child failed"}}}}),
                json!({"method":"item/completed","params":{"threadId":"b","item":{"id":"cmd","type":"commandExecution","command":"pwd","status":"completed"}}}),
                json!({"method":"item/completed","params":{"threadId":"th_1","item":{"type":"collabAgentToolCall","tool":"wait","agentsStates":{"a":{"status":"completed"},"b":{"status":"completed","message":"reviewed"}}}}}),
            ],
        );
        assert_eq!(parser.turn_id.as_deref(), Some("turn_1"));
        assert!(!parser.finished);
        assert!(
            matches!(events.as_slice(), [
            AgentEvent::ToolCallStart{id:a,name,..},
            AgentEvent::AgentModel{call_id:model_id,..},
            AgentEvent::ToolCallStart{id:b,..},
            AgentEvent::ToolCallStart{id:c,..},
            AgentEvent::AgentStep{call_id:cmd,..},
            AgentEvent::AgentStep{call_id:msg,..},
            AgentEvent::ToolCallFinish{id:first,success:true,output,..},
            AgentEvent::ToolCallFinish{id:failed,success:false,..},
            AgentEvent::AgentStep{call_id:cmd_end,..},
            AgentEvent::ToolCallFinish{id:last,success:true,output:report,..},
        ] if name=="Agent" && a==model_id && a==msg && a==first && b==cmd && b==cmd_end && b==last && c==failed && output=="private" && report=="reviewed"),
            "{events:?}"
        );
        let parent = feed(
            &mut parser,
            &[
                json!({"method":"item/completed","params":{"threadId":"th_1","item":{"id":"msg","type":"agentMessage","text":"summary"}}}),
                json!({"method":"turn/completed","params":{"threadId":"th_1","turn":{"status":"completed"}}}),
            ],
        );
        assert_eq!(
            parent,
            [
                AgentEvent::TextDelta("summary".into()),
                AgentEvent::Done(DoneStatus::Completed)
            ]
        );
    }

    #[test]
    fn parses_a_turn() {
        let (mut parser, _) = running(&request("hi"));
        // Recorded from `codex app-server` 0.171, trimmed.
        let events = feed(
            &mut parser,
            &[
                json!({"method":"turn/started","params":{"threadId":"th_1","turn":{"id":"turn_1","status":"inProgress"}}}),
                json!({"method":"item/started","params":{"item":{"type":"reasoning","id":"rs_1","summary":[],"content":[]},"threadId":"th_1","turnId":"turn_1"}}),
                json!({"method":"item/reasoning/summaryTextDelta","params":{"itemId":"rs_1","delta":"Looking","summaryIndex":0}}),
                json!({"method":"item/reasoning/summaryTextDelta","params":{"itemId":"rs_1","delta":" around","summaryIndex":0}}),
                json!({"method":"item/completed","params":{"item":{"type":"reasoning","id":"rs_1","summary":["Looking around"],"content":[]}}}),
                json!({"method":"item/agentMessage/delta","params":{"itemId":"msg_1","delta":"Checking."}}),
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"msg_1","text":"Checking.","phase":"commentary"}}}),
                json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"call_1","command":"/bin/zsh -lc ls","commandActions":[{"type":"listFiles","command":"ls"}],"status":"inProgress"}}}),
                json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"call_1","command":"/bin/zsh -lc ls","aggregatedOutput":"a\nb\n","exitCode":0,"status":"completed"}}}),
                json!({"method":"item/started","params":{"item":{"type":"fileChange","id":"call_2","changes":[{"path":"/tmp/repo/a.txt","kind":{"type":"update","move_path":null},"diff":"@@ -1 +1 @@\n-hello\n+bye\n"}],"status":"inProgress"}}}),
                json!({"method":"item/completed","params":{"item":{"type":"fileChange","id":"call_2","changes":[{"path":"/tmp/repo/a.txt","kind":{"type":"update","move_path":null},"diff":"@@ -1 +1 @@\n-hello\n+bye\n"}],"status":"completed"}}}),
                json!({"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"total":{"inputTokens":9000,"cachedInputTokens":4000,"outputTokens":60,"reasoningOutputTokens":10,"totalTokens":9060},"last":{"inputTokens":5000,"cachedInputTokens":3000,"outputTokens":40,"reasoningOutputTokens":10,"totalTokens":5040},"modelContextWindow":258400}}}),
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"msg_2","text":"Done.","phase":"final_answer"}}}),
                json!({"method":"turn/completed","params":{"threadId":"th_1","turn":{"id":"turn_1","status":"completed","error":null}}}),
            ],
        );
        let patch = EditPatch::from_unified_diff("@@ -1 +1 @@\n-hello\n+bye\n", false);
        assert!(patch.is_some());
        assert_eq!(
            events,
            vec![
                AgentEvent::ThinkingDelta("Looking".into()),
                AgentEvent::ThinkingDelta(" around".into()),
                AgentEvent::TextDelta("Checking.".into()),
                AgentEvent::ToolCallStart {
                    id: "call_1".into(),
                    name: "Bash".into(),
                    input: json!({ "command": "ls" }),
                },
                AgentEvent::ToolCallFinish {
                    id: "call_1".into(),
                    output: "a\nb\n".into(),
                    success: true,
                    patch: None,
                },
                AgentEvent::ToolCallStart {
                    id: "call_2".into(),
                    name: "Edit".into(),
                    input: json!({ "changes": [{ "path": "/tmp/repo/a.txt", "kind": "update" }] }),
                },
                AgentEvent::ToolCallFinish {
                    id: "call_2".into(),
                    output: "/tmp/repo/a.txt".into(),
                    success: true,
                    patch,
                },
                AgentEvent::Usage {
                    input_tokens: 5000,
                    output_tokens: 40,
                    total_tokens: 5040,
                    context_window: Some(258_400),
                },
                AgentEvent::TextDelta("\n\nDone.".into()),
                AgentEvent::TurnMetrics(
                    TurnMetrics::from_counts(5000, 40, 3000, 0, Some(5000)).unwrap()
                ),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );
        assert!(parser.incomplete_eof_error().is_none());
    }

    #[test]
    fn a_command_approval_goes_to_the_user() {
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"id":0,"method":"item/commandExecution/requestApproval","params":{"threadId":"th_1","turnId":"turn_1","itemId":"call_1","command":"/bin/zsh -lc 'touch x'","cwd":"/tmp/repo","reason":"needs write","availableDecisions":["accept",{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["touch"]}},"cancel"]}}),
            ],
        );
        let [AgentEvent::PermissionRequest(request)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(request.tool, "Bash");
        assert_eq!(request.description, "touch x");
        let allow: Value = serde_json::from_str(&permission_response(request, true)).unwrap();
        assert_eq!(
            allow,
            json!({ "id": 0, "result": { "decision": "accept" } })
        );
        // No "decline" on offer: no stops the turn.
        let deny: Value = serde_json::from_str(&permission_response(request, false)).unwrap();
        assert_eq!(deny["result"]["decision"], "cancel");

        // Codex settled it itself: the prompt goes away.
        let events = feed(
            &mut parser,
            &[
                json!({"method":"serverRequest/resolved","params":{"threadId":"th_1","requestId":0}}),
            ],
        );
        assert_eq!(
            events,
            [AgentEvent::PermissionCancelled {
                request_id: request.request_id.clone()
            }]
        );
    }

    #[test]
    fn a_file_change_approval_names_the_files() {
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"item/started","params":{"item":{"type":"fileChange","id":"call_2","changes":[{"path":"/tmp/repo/a.txt","kind":{"type":"add"},"diff":"hi\n"}],"status":"inProgress"}}}),
                json!({"id":"r1","method":"item/fileChange/requestApproval","params":{"itemId":"call_2","reason":null,"grantRoot":null}}),
            ],
        );
        let AgentEvent::PermissionRequest(request) = &events[1] else {
            panic!("{events:?}");
        };
        assert_eq!(request.tool, "Edit");
        assert_eq!(
            request.input,
            json!({ "changes": [{ "path": "/tmp/repo/a.txt", "kind": "add" }] })
        );
        let deny: Value = serde_json::from_str(&permission_response(request, false)).unwrap();
        assert_eq!(
            deny,
            json!({ "id": "r1", "result": { "decision": "decline" } })
        );
    }

    #[test]
    fn a_file_move_reports_both_paths_for_review_and_approval() {
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"item/started","params":{"item":{"type":"fileChange","id":"call_2","changes":[{"path":"/tmp/repo/from.txt","kind":{"type":"update","move_path":"/tmp/repo/to.txt"},"diff":"@@ -1 +1 @@\n-old\n+new\n"}],"status":"inProgress"}}}),
                json!({"id":"r1","method":"item/fileChange/requestApproval","params":{"itemId":"call_2"}}),
            ],
        );
        let [
            AgentEvent::ToolCallStart { input, .. },
            AgentEvent::PermissionRequest(request),
        ] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        let paths = ["/tmp/repo/from.txt", "/tmp/repo/to.txt"];
        assert_eq!(crate::harness::tool_file_paths(input), paths);
        assert_eq!(crate::harness::tool_file_paths(&request.input), paths);
    }

    #[test]
    fn a_permissions_request_grants_what_it_asks_for_the_turn() {
        let (mut parser, _) = running(&request("hi"));
        let asked = json!({ "network": { "enabled": true } });
        let events = feed(
            &mut parser,
            &[
                json!({"id":4,"method":"item/permissions/requestApproval","params":{"permissions":asked,"reason":"fetch deps","cwd":"/tmp/repo"}}),
            ],
        );
        let [AgentEvent::PermissionRequest(request)] = events.as_slice() else {
            panic!("{events:?}");
        };
        let allow: Value = serde_json::from_str(&permission_response(request, true)).unwrap();
        assert_eq!(
            allow["result"],
            json!({ "permissions": asked, "scope": "turn" })
        );
        let deny: Value = serde_json::from_str(&permission_response(request, false)).unwrap();
        assert_eq!(
            deny["result"],
            json!({ "permissions": {}, "scope": "turn" })
        );
    }

    #[test]
    fn a_question_is_answered_by_its_id() {
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"id":5,"method":"item/tool/requestUserInput","params":{"threadId":"th_1","turnId":"turn_1","itemId":"call_3","questions":[
                    {"id":"db","header":"Database","question":"Which database?","isOther":true,"isSecret":false,"options":[{"label":"Postgres","description":"SQL"},{"label":"Redis","description":"KV"}]},
                    {"id":"name","header":"Name","question":"Project name?","isOther":false,"isSecret":false,"options":null}
                ]}}),
            ],
        );
        let [AgentEvent::PermissionRequest(request)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(request.tool, QUESTION_TOOL);
        assert_eq!(
            request.input["questions"][0]["options"][0]["id"],
            "Postgres"
        );
        assert_eq!(request.input["questions"][1]["allowCustom"], true);
        let mut answered = request.clone();
        answered.input["selections"] = json!({
            "db": { "selected": ["Postgres"] },
            "name": { "custom": "atlas" },
        });
        let reply: Value = serde_json::from_str(&permission_response(&answered, true)).unwrap();
        assert_eq!(
            reply,
            json!({ "id": 5, "result": { "answers": {
                "db": { "answers": ["Postgres"] },
                "name": { "answers": ["atlas"] },
            }}})
        );
        let skipped: Value = serde_json::from_str(&permission_response(request, false)).unwrap();
        assert_eq!(skipped["result"], json!({ "answers": {} }));
    }

    #[test]
    fn an_mcp_tool_confirmation_is_a_yes_or_no() {
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"id":6,"method":"mcpServer/elicitation/request","params":{"serverName":"docs","threadId":"th_1","mode":"form","message":"Allow docs to search?","requestedSchema":{"type":"object","properties":{}}}}),
                json!({"id":7,"method":"mcpServer/elicitation/request","params":{"serverName":"docs","threadId":"th_1","mode":"url","message":"Sign in","url":"https://example.com","elicitationId":"e"}}),
                json!({"id":8,"method":"item/tool/call","params":{}}),
            ],
        );
        let [AgentEvent::PermissionRequest(request)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(request.tool, "docs");
        assert_eq!(request.description, "Allow docs to search?");
        let allow: Value = serde_json::from_str(&permission_response(request, true)).unwrap();
        assert_eq!(
            allow["result"],
            json!({ "action": "accept", "content": {} })
        );
        let sent = lines(parser.take_replies());
        assert_eq!(
            sent[0],
            json!({ "id": 7, "result": { "action": "decline" } })
        );
        assert_eq!(sent[1]["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn a_confirmation_names_the_files_the_tool_uploads() {
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"id":6,"method":"mcpServer/elicitation/request","params":{"serverName":"bencode-backlog","threadId":"th_1","mode":"form","message":"Allow Backlog to comment?","requestedSchema":{"type":"object","properties":{}},"_meta":{"codex_approval_kind":"mcp_tool_call","tool_params":{"key":"PROJ-1","attachmentPaths":["/tmp/shot.png"]}}}}),
            ],
        );
        let [AgentEvent::PermissionRequest(request)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(
            request.description,
            "Attach /tmp/shot.png: Allow Backlog to comment?"
        );
        // The Digest asks from the input alone.
        assert!(
            crate::harness::summarize_tool_input(&request.tool, &request.input)
                .starts_with("Attach /tmp/shot.png: ")
        );
    }

    #[test]
    fn a_follow_up_steers_the_running_turn() {
        let mut parser = CodexParser::new(&request("hi"));
        // Before the turn has an id, it waits.
        parser.steer(1, "also this", &[]);
        assert!(parser.take_replies().is_empty());
        let (mut parser, _) = running(&request("hi"));
        parser.steer(1, "also this", &[]);
        let sent = lines(parser.take_replies());
        assert_eq!(sent[0]["method"], "turn/steer");
        assert_eq!(
            sent[0]["params"],
            json!({ "threadId": "th_1", "expectedTurnId": "turn_1", "input": [{ "type": "text", "text": "also this" }] })
        );
        parser.parse_line(
            &json!({ "id": sent[0]["id"], "result": { "turnId": "turn_1" } }).to_string(),
        );
        assert_eq!(parser.take_steer_outcomes(), [(1, true)]);

        // One the turn ended before taking goes back.
        parser.steer(2, "late", &[]);
        let sent = lines(parser.take_replies());
        feed(
            &mut parser,
            &[
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_1","status":"completed"}}}),
            ],
        );
        assert_eq!(parser.take_steer_outcomes(), [(2, false)]);
        parser.parse_line(&json!({ "id": sent[0]["id"], "result": {} }).to_string());
        assert!(parser.take_steer_outcomes().is_empty());
        parser.steer(3, "after", &[]);
        assert_eq!(parser.take_steer_outcomes(), [(3, false)]);
    }

    #[test]
    fn failed_and_interrupted_turns() {
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"error","params":{"error":{"message":"stream disconnected"},"willRetry":true}}),
                json!({"method":"error","params":{"error":{"message":"quota"},"willRetry":false}}),
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_1","status":"failed","error":{"message":"quota"}}}}),
            ],
        );
        assert_eq!(
            events,
            [
                AgentEvent::Error("quota".into()),
                AgentEvent::Done(DoneStatus::Failed)
            ]
        );
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_1","status":"interrupted"}}}),
            ],
        );
        assert_eq!(events, [AgentEvent::Done(DoneStatus::Cancelled)]);
    }

    #[test]
    fn a_usage_limit_is_reported_once_with_its_reset() {
        let message = "You\u{2019}ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 1:51 PM.";
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"error","params":{"error":{"message":message},"willRetry":false}}),
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_1","status":"failed","error":{"message":message}}}}),
            ],
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::Error(_)))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::UsageLimited { resets_at: Some(_) }))
                .count(),
            1
        );
    }

    #[test]
    fn running_out_of_credits_names_the_reset_of_the_used_up_window() {
        let limits = |session: i64, weekly: i64| {
            json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
                "limitId":"codex",
                "primary":{"usedPercent":session,"windowDurationMins":300,"resetsAt":1798533000},
                "secondary":{"usedPercent":weekly,"windowDurationMins":10080,"resetsAt":1799119000}}}})
        };
        let credits = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
            "limitId":"premium","primary":null,"secondary":null,
            "rateLimitReachedType":"workspace_owner_credits_depleted"}}});
        let error = json!({"method":"error","params":{"error":{
            "message":"Your workspace is out of credits. Add credits to continue.",
            "codexErrorInfo":"usageLimitExceeded"},"willRetry":false}});
        let reset = |updates: &[Value]| {
            let (mut parser, _) = running(&request("hi"));
            feed(&mut parser, updates);
            feed(&mut parser, std::slice::from_ref(&error))
                .into_iter()
                .find_map(|event| match event {
                    AgentEvent::UsageLimited { resets_at } => Some(resets_at),
                    _ => None,
                })
                .expect("a usage limit")
        };
        assert_eq!(
            reset(&[limits(99, 16), limits(100, 16), credits.clone()]),
            Some(1_798_533_000_000)
        );
        // Both spent: the later one.
        assert_eq!(reset(&[limits(100, 100)]), Some(1_799_119_000_000));
        // Room left, or nothing known: the credits alone are out.
        assert_eq!(reset(&[limits(100, 16), limits(3, 16)]), None);
        assert_eq!(reset(std::slice::from_ref(&credits)), None);
    }

    #[test]
    fn codex_flags_early_eof_until_turn_completes() {
        let (mut parser, _) = running(&request("hi"));
        assert!(parser.incomplete_eof_error().is_some());
        feed(
            &mut parser,
            &[
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":"partial"}}}),
            ],
        );
        assert!(parser.incomplete_eof_error().is_some());
        feed(
            &mut parser,
            &[
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_1","status":"completed"}}}),
            ],
        );
        assert!(parser.incomplete_eof_error().is_none());
    }

    #[test]
    fn a_reset_is_read_as_local_time() {
        let now: jiff::Zoned = "2026-12-03T13:28:00+07:00[Asia/Ho_Chi_Minh]"
            .parse()
            .unwrap();
        let at = |text: &str| {
            usage_limit_reset(text, None, &now)
                .flatten()
                .map(|ms| jiff::Timestamp::from_millisecond(ms).unwrap().to_string())
        };
        let later = "You've hit your usage limit. Try again at 1:51 PM.";
        assert_eq!(at(later).as_deref(), Some("2026-12-03T06:51:00Z"));
        let past = "You've hit your usage limit. Try again at 9:05 AM.";
        assert_eq!(at(past).as_deref(), Some("2026-12-04T02:05:00Z"));
        let just_now = "You've hit your usage limit. Try again at 1:27 PM.";
        assert_eq!(at(just_now).as_deref(), Some("2026-12-03T06:27:00Z"));
        let dated = "You've hit your usage limit. Try again at Dec 5th, 2026 1:51 PM.";
        assert_eq!(at(dated).as_deref(), Some("2026-12-05T06:51:00Z"));
        assert_eq!(
            usage_limit_reset("You've hit your usage limit.", None, &now),
            Some(None)
        );
        assert_eq!(
            usage_limit_reset(
                "Your workspace is out of credits. Add credits to continue.",
                None,
                &now
            ),
            Some(None)
        );
        assert_eq!(
            usage_limit_reset(
                "You hit your spend cap set in your workspace. Increase your spend cap to continue.",
                None,
                &now
            ),
            Some(None)
        );
        assert_eq!(
            usage_limit_reset("You've reached your workspace credit limit", None, &now),
            Some(None)
        );
        assert_eq!(
            usage_limit_reset(
                "Usage limit reached. You've reached your usage limit.",
                None,
                &now
            ),
            Some(None)
        );
        for variant in [
            "usageLimitExceeded",
            "rateLimitExceeded",
            "apiKeySpendLimitExceeded",
            "projectSpendLimitExceeded",
            "organizationSpendLimitExceeded",
        ] {
            assert_eq!(
                usage_limit_reset("Limit hit", Some(&json!(variant)), &now),
                Some(None),
                "expected {variant} to trigger usage limit"
            );
        }
        assert_eq!(
            usage_limit_reset("Context full", Some(&json!("contextWindowExceeded")), &now),
            None
        );
        assert_eq!(usage_limit_reset("quota", None, &now), None);
    }

    #[test]
    fn workspace_credits_and_error_info_trigger_usage_limit_once() {
        let message = "Your workspace is out of credits. Add credits to continue.";
        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"error","params":{"error":{"message":message},"willRetry":false}}),
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_1","status":"failed","error":{"message":message,"codexErrorInfo":"usageLimitExceeded"}}}}),
            ],
        );
        assert_eq!(
            events,
            [
                AgentEvent::Error(message.into()),
                AgentEvent::UsageLimited { resets_at: None },
                AgentEvent::Done(DoneStatus::Failed),
            ]
        );

        let (mut parser, _) = running(&request("hi"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"error","params":{"error":{"message":"Request blocked by policy limit"},"willRetry":false}}),
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_1","status":"failed","error":{"message":"Request blocked by policy limit","codexErrorInfo":"organizationSpendLimitExceeded"}}}}),
            ],
        );
        assert_eq!(
            events,
            [
                AgentEvent::Error("Request blocked by policy limit".into()),
                AgentEvent::UsageLimited { resets_at: None },
                AgentEvent::Done(DoneStatus::Failed),
            ]
        );
    }

    #[test]
    fn extracts_codex_command_formats() {
        // String command
        let item1 = json!({ "command": "cargo test" });
        assert_eq!(codex_command_text(&item1), Some("cargo test".into()));

        // Posix shell array with -c / -lc
        let item2 = json!({ "command": ["/bin/zsh", "-lc", "cargo check --all"] });
        assert_eq!(codex_command_text(&item2), Some("cargo check --all".into()));

        let item3 = json!({ "command": ["bash", "-c", "echo hello"] });
        assert_eq!(codex_command_text(&item3), Some("echo hello".into()));

        // PowerShell array
        let item4 = json!({ "command": ["pwsh.exe", "-Command", "Get-ChildItem"] });
        assert_eq!(codex_command_text(&item4), Some("Get-ChildItem".into()));

        // Cmd array
        let item5 = json!({ "command": ["cmd.exe", "/c", "dir /s"] });
        assert_eq!(codex_command_text(&item5), Some("dir /s".into()));

        // Plain argv array with no shell wrapper
        let item6 = json!({ "command": ["git", "status", "-s"] });
        assert_eq!(codex_command_text(&item6), Some("git status -s".into()));

        // Fallback commandActions / parsed_cmd
        let item7 = json!({
            "commandActions": [
                { "command": "rg --files -g AGENTS.md" }
            ]
        });
        assert_eq!(
            codex_command_text(&item7),
            Some("rg --files -g AGENTS.md".into())
        );

        // The app-server's launcher string.
        let item9 = json!({ "command": "/bin/zsh -lc 'sleep 3'" });
        assert_eq!(codex_command_text(&item9), Some("sleep 3".into()));
        let item10 = json!({
            "command": "/bin/zsh -lc \"sed -i '' 's/a/b/' x\"",
            "commandActions": [{ "type": "unknown", "command": "sed -i '' 's/a/b/' x" }]
        });
        assert_eq!(
            codex_command_text(&item10),
            Some("sed -i '' 's/a/b/' x".into())
        );
        let item11 = json!({ "command": "/bin/zsh -lc \"echo $HOME\"" });
        assert_eq!(codex_command_text(&item11), Some("\"echo $HOME\"".into()));

        let item8 = json!({
            "parsed_cmd": [
                { "cmd": "find . -name Cargo.toml" }
            ]
        });
        assert_eq!(
            codex_command_text(&item8),
            Some("find . -name Cargo.toml".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn initialize_line_reaches_a_line_buffered_app_server() {
        let mut req = request("hi");
        req.cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let mut parser = CodexParser::new(&req);
        let mut spec = build_spec(&req, PathBuf::from("/bin/sh"), &mut parser);
        // A minimal line-buffered fake `codex app-server`: each `read` blocks
        // until the client sends a trailing newline.
        spec.args = vec![
            "-c".into(),
            concat!(
                "IFS= read -r init || exit 1; ",
                "printf '%s\\n' '{\"id\":1,\"result\":{\"userAgent\":\"fake\"}}'; ",
                "IFS= read -r initialized || exit 1; ",
                "IFS= read -r thread_req || exit 1; ",
                "printf '%s\\n' '{\"id\":2,\"result\":{\"thread\":{\"id\":\"th_1\"}}}'; ",
                "IFS= read -r turn_req || exit 1; ",
                "printf '%s\\n' '{\"id\":3,\"result\":{\"turn\":{\"id\":\"turn_1\",\"status\":\"inProgress\"}}}'; ",
                "printf '%s\\n' '{\"method\":\"item/agentMessage/delta\",\"params\":{\"itemId\":\"m1\",\"delta\":\"hello\"}}'; ",
                "printf '%s\\n' '{\"method\":\"turn/completed\",\"params\":{\"turn\":{\"id\":\"turn_1\",\"status\":\"completed\"}}}'",
            )
            .into(),
        ];

        let (launch, handle, mut rx) = Launch::new(Some(permission_response), true);
        launch.spawn(spec, parser).unwrap();
        let events = crate::harness::runtime::runtime().block_on(async {
            tokio::time::timeout(Duration::from_secs(2), async {
                let mut out = Vec::new();
                while let Some(event) = rx.recv().await {
                    out.push(event);
                }
                out
            })
            .await
        });
        let Ok(events) = events else {
            handle.cancel();
            panic!("codex app-server handshake timed out waiting for newline on stdin");
        };
        assert!(
            events.contains(&AgentEvent::TextDelta("hello".into())),
            "{events:?}"
        );
        assert!(
            events.contains(&AgentEvent::Done(DoneStatus::Completed)),
            "{events:?}"
        );
    }

    #[test]
    fn token_usage_ignores_pre_turn_and_duplicate_notifications() {
        let mut req = request("again");
        req.resume_id = Some("th_old".into());
        let mut parser = CodexParser::new(&req);
        let init: Value = serde_json::from_str(&parser.initialize()).unwrap();
        parser.parse_line(&json!({ "id": init["id"], "result": {} }).to_string());
        let sent = lines(parser.take_replies());
        // Pre-turn usage emitted during `thread/resume` does not count as this turn's spend.
        let prior = json!({
            "method": "thread/tokenUsage/updated",
            "params": { "tokenUsage": {
                "total": { "inputTokens": 4000, "cachedInputTokens": 1000, "outputTokens": 20, "totalTokens": 4020 },
                "last": { "inputTokens": 4000, "cachedInputTokens": 1000, "outputTokens": 20, "totalTokens": 4020 },
                "modelContextWindow": 258400
            }}
        });
        feed(&mut parser, std::slice::from_ref(&prior));
        parser.parse_line(
            &json!({ "id": sent[1]["id"], "result": { "thread": { "id": "th_old" } } }).to_string(),
        );
        let turn = lines(parser.take_replies()).remove(0);
        parser.parse_line(
            &json!({ "id": turn["id"], "result": { "turn": { "id": "turn_2", "status": "inProgress" } } })
                .to_string(),
        );

        let current = json!({
            "method": "thread/tokenUsage/updated",
            "params": { "tokenUsage": {
                "total": { "inputTokens": 9000, "cachedInputTokens": 4000, "outputTokens": 60, "totalTokens": 9060 },
                "last": { "inputTokens": 5000, "cachedInputTokens": 3000, "outputTokens": 40, "totalTokens": 5040 },
                "modelContextWindow": 258400
            }}
        });
        let events = feed(
            &mut parser,
            &[
                prior,
                current.clone(),
                current,
                json!({"method":"turn/completed","params":{"turn":{"id":"turn_2","status":"completed"}}}),
            ],
        );
        let metrics = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::TurnMetrics(m) => Some(m),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            *metrics,
            TurnMetrics::from_counts(5000, 40, 3000, 0, Some(5000)).unwrap()
        );
    }

    #[test]
    fn plan_items_and_reasoning_text_deltas_reach_the_transcript() {
        let (mut parser, _) = running(&request("plan it"));
        let events = feed(
            &mut parser,
            &[
                json!({"method":"item/reasoning/textDelta","params":{"itemId":"rs_1","delta":"Step 1","contentIndex":0}}),
                json!({"method":"item/completed","params":{"item":{"type":"reasoning","id":"rs_1","summary":[],"content":["Step 1"]}}}),
                json!({"method":"item/plan/delta","params":{"itemId":"pl_1","delta":"## Plan\n- A"}}),
                json!({"method":"item/completed","params":{"item":{"type":"plan","id":"pl_1","text":"## Plan\n- A"}}}),
                json!({"method":"item/completed","params":{"item":{"type":"plan","id":"pl_2","text":"Done."}}}),
            ],
        );
        assert_eq!(
            events,
            vec![
                AgentEvent::ThinkingDelta("Step 1".into()),
                AgentEvent::TextDelta("## Plan\n- A".into()),
                AgentEvent::TextDelta("\n\nDone.".into()),
            ]
        );
    }
}
