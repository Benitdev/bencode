//! Claude Code CLI over its stream-json protocol, the same wire format the
//! Claude Agent SDK (and MonoCode's `claudeProtocol.ts`) uses:
//! the prompt goes in as an NDJSON user message on stdin, permission prompts
//! arrive as `control_request`/`can_use_tool` and are answered with a
//! `control_response` on stdin.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};

use crate::harness::attachments::{self, Attachment};
use crate::harness::events::{AgentEvent, DoneStatus, PermissionRequest, TurnMetrics};
use crate::harness::patch::EditPatch;
use crate::harness::process::{Launch, LineParser, ProcessSpec, StdinMode};
use crate::harness::resolver::HarnessResolver;
use crate::harness::{PermissionPolicy, SpawnRequest, str_field, summarize_tool_input};

pub mod session_files;
mod shared_mcp;
mod tasks;

use tasks::{is_agent_tool, is_subagent_message};

const DENY_MESSAGE: &str = "User declined tool execution.";
/// MonoCode `RESUME_GRACE_MS`: how long a finished background task or a
/// steered follow-up may take to wake Claude before the turn is let go anyway.
/// The follow-up turn normally starts within a second or two.
const RESUME_GRACE: Duration = Duration::from_secs(15);
/// Brief grace after `result` when a new assistant message started after a
/// mid-turn steer: Claude usually folded the steer into that message, but if
/// the API request was already in flight, turn 2 starts locally right away.
const STEER_SETTLE_GRACE: Duration = Duration::from_millis(1500);

pub(super) fn spawn(req: &SpawnRequest, launch: Launch) -> Result<()> {
    let program = HarnessResolver::resolve_claude().unwrap_or_else(|| "claude".into());
    let shared =
        (req.account.as_ref()).and_then(|profile| shared_mcp::config_file(profile, &req.cwd));
    let spec = ProcessSpec {
        program,
        args: build_args(req, shared.as_deref()),
        cwd: req.cwd.clone(),
        stdin: StdinMode::Protocol {
            initial: format!(
                "{}\n",
                user_message(&prompt_with_effort(req), &req.attachments)
            ),
        },
        account: req.account.clone(),
        env: super::app_env_with_computer(req),
    };
    launch.spawn(spec, ClaudeParser::default())
}

/// `shared_mcp`: the file of the default account's MCP servers, for a
/// thread on another account (`shared_mcp.rs`).
fn build_args(req: &SpawnRequest, shared_mcp: Option<&std::path::Path>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
    ]
    .map(String::from)
    .to_vec();
    // Added to the user's own servers. The flag takes several values, so
    // it goes before the others.
    let offered = (!req.mcp_servers.is_empty()).then(|| {
        let servers: serde_json::Map<String, serde_json::Value> = (req.mcp_servers.iter())
            .map(|launch| {
                let server = serde_json::json!({
                    "type": "stdio",
                    "command": launch.command,
                    "args": launch.args,
                });
                (launch.name.clone(), server)
            })
            .collect();
        serde_json::json!({ "mcpServers": servers }).to_string()
    });
    let shared = shared_mcp.map(|path| path.to_string_lossy().into_owned());
    let configs: Vec<String> = shared.into_iter().chain(offered).collect();
    if !configs.is_empty() {
        args.push("--mcp-config".into());
        args.extend(configs);
    }
    if req
        .mcp_servers
        .iter()
        .any(|launch| launch.name == crate::mcp::COMPUTER_SERVER)
    {
        // The app asks once per desktop grant. Other MCP tools keep their
        // existing permission rules.
        args.push("--allowedTools".into());
        args.push(format!("mcp__{}__*", crate::mcp::COMPUTER_SERVER));
    }

    // MonoCode `runtimeModeToPermission`: always pass a mode, so the user's
    // `permissions.defaultMode` cannot silently change what the picker says.
    let asked_mode = if req.plan {
        Some("plan")
    } else {
        match req.permission {
            // MonoCode `full-access`: bypass, but keep the prompt channel so
            // AskUserQuestion still reaches the user (the app allows the rest).
            PermissionPolicy::AutoApprove => Some("bypassPermissions"),
            PermissionPolicy::Ask => Some("default"),
            PermissionPolicy::AcceptEdits => Some("acceptEdits"),
            PermissionPolicy::Auto => Some("auto"),
        }
    };
    if asked_mode == Some("bypassPermissions") {
        args.push("--allow-dangerously-skip-permissions".into());
    }
    match asked_mode {
        None => args.push("--dangerously-skip-permissions".into()),
        Some(mode) => args.extend([
            "--permission-mode".into(),
            mode.into(),
            "--permission-prompt-tool".into(),
            "stdio".into(),
        ]),
    }
    let setting = |id: &str| req.settings.get(id).map(String::as_str);
    if let Some(settings) = cli_settings(req) {
        args.extend(["--settings".into(), settings]);
    }
    if let Some(model) = &req.model {
        // MonoCode `resolveClaudeApiModelId`: the 1M window is a model suffix.
        let model = match setting("context") {
            Some("1m") => format!("{model}[1m]"),
            _ => model.clone(),
        };
        args.extend(["--model".into(), model]);
    }
    if let Some(effort) = cli_effort(setting("effort")) {
        args.extend(["--effort".into(), effort.into()]);
    }
    // MonoCode: a Mono's rules ride in the system prompt, where every
    // turn has them and compaction cannot fold them away.
    if let Some(system) = req.system_prompt.as_ref().filter(|s| !s.is_empty()) {
        args.extend(["--append-system-prompt".into(), system.clone()]);
    }
    if let Some(resume) = &req.resume_id {
        args.extend(["--resume".into(), resume.clone()]);
    }
    args
}

/// MonoCode `normalizeClaudeCliEffort`: Ultracode runs at `xhigh`;
/// Ultrathink is a prompt prefix, not a CLI effort.
fn cli_effort(effort: Option<&str>) -> Option<&str> {
    match effort? {
        "ultrathink" | "" => None,
        "ultracode" => Some("xhigh"),
        other => Some(other),
    }
}

/// MonoCode `launchOptions().settings`, as the `--settings` JSON.
fn cli_settings(req: &SpawnRequest) -> Option<String> {
    let on = |id: &str| req.settings.get(id).is_some_and(|v| v == "true");
    let mut settings = serde_json::Map::new();
    if on("thinking") {
        settings.insert("alwaysThinkingEnabled".into(), true.into());
    }
    if on("fast") {
        settings.insert("fastMode".into(), true.into());
    }
    if req.settings.get("effort").is_some_and(|e| e == "ultracode") {
        settings.insert("ultracode".into(), true.into());
    }
    if req.disable_hooks {
        settings.insert("disableAllHooks".into(), true.into());
    }
    (!settings.is_empty()).then(|| Value::Object(settings).to_string())
}

/// MonoCode `applyClaudePromptEffortPrefix`.
fn prompt_with_effort(req: &SpawnRequest) -> String {
    if req.settings.get("effort").is_none_or(|e| e != "ultrathink") {
        return req.prompt.clone();
    }
    if req.prompt.is_empty() {
        "Ultrathink:".into()
    } else {
        format!("Ultrathink:\n{}", req.prompt)
    }
}

/// Generates an RFC 4122 v4-shaped UUID so `--replay-user-messages` echoes
/// each steered follow-up back with its own identifier.
fn steer_uuid(id: u64) -> String {
    static NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let hi: u64 = (u64::from(std::process::id()) << 32) ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let lo: u64 = id.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ now;
    let a = (hi >> 32) as u32;
    let b = ((hi >> 16) & 0xffff) as u16;
    let c = ((hi & 0x0fff) as u16) | 0x4000;
    let d = (((lo >> 48) & 0x3fff) as u16) | 0x8000;
    let e = lo & 0x0000_ffff_ffff_ffff;
    format!("{a:08x}-{b:04x}-{c:04x}-{d:04x}-{e:012x}")
}

/// A follow-up written into a running turn (MonoCode `steerClaudeTurn`):
/// Claude folds it into the turn it is working on or runs it as the next turn.
fn steer_message(prompt: &str, files: &[Attachment], uuid: &str) -> String {
    json!({
        "type": "user",
        "uuid": uuid,
        "session_id": "",
        "parent_tool_use_id": null,
        "message": { "role": "user", "content": attachments::claude_content(prompt, files) },
    })
    .to_string()
}

fn user_message(prompt: &str, files: &[Attachment]) -> String {
    json!({
        "type": "user",
        "session_id": "",
        "parent_tool_use_id": null,
        "message": { "role": "user", "content": attachments::claude_content(prompt, files) },
    })
    .to_string()
}

pub(super) fn permission_response(request: &PermissionRequest, allow: bool) -> String {
    let decision = if allow {
        json!({ "behavior": "allow", "updatedInput": request.input })
    } else {
        json!({ "behavior": "deny", "message": DENY_MESSAGE })
    };
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request.request_id, "response": decision },
    })
    .to_string()
}

/// A task Claude runs for the session (MonoCode `BackgroundTask`):
/// a subagent, a shell it backgrounded, a monitor.
struct BackgroundTask {
    id: String,
    description: String,
    tool_use_id: Option<String>,
}

/// A subagent's task (MonoCode `LiveAgentTask`), by the Agent call that
/// spawned it.
struct AgentTask {
    call_id: String,
    backgrounded: bool,
}

/// One steered follow-up sent on stdin, correlated with Claude's
/// `--replay-user-messages` echo via its `uuid`.
struct TrackedSteer {
    id: u64,
    uuid: String,
    replayed: bool,
}

/// Whether a steered follow-up sent on stdin has been picked up by Claude.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SteerWait {
    #[default]
    None,
    /// Written to stdin, and no correlated reply/follow-up turn has started
    /// since: turn 1's `result` cannot have answered it.
    Pending,
    /// The steer was replayed and a new assistant message started after it
    /// (likely folding it in, though a follow-up turn may still start).
    MaybeFolded,
}

#[derive(Default)]
pub struct ClaudeParser {
    session_announced: bool,
    /// Message ids whose text already arrived via `stream_event` deltas, so the
    /// trailing `assistant` snapshot must not repeat it.
    streamed_messages: HashSet<String>,
    /// All parent assistant message ids already seen in this process.
    seen_messages: HashSet<String>,
    current_stream_message: Option<String>,
    /// The parent's tool calls, by id: name and input.
    tools: HashMap<String, (String, Value)>,
    /// The ids of its Agent calls, in the order they started.
    agent_calls: Vec<String>,
    /// A `rate_limit_event` refused the turn; its reset time, when given.
    rate_limited: Option<Option<i64>>,
    /// Follow-ups waiting to be written into the running turn.
    replies: Vec<String>,
    /// Steered follow-ups awaiting CLI replay + answer confirmation.
    tracked_steers: Vec<TrackedSteer>,
    /// Decided per-steer outcomes waiting for `pump` to drain.
    steer_outcomes: Vec<(u64, bool)>,
    /// Whether this CLI process has emitted any non-tool-result `user` replay.
    saw_user_replay: bool,
    /// Whether a background task notification is expected to wake the next turn.
    woken_by_task: bool,
    /// Whether the active turn was woken after `result` specifically for a steer.
    in_followup_turn: bool,
    /// Every task Claude still runs, in the order they started. Each ends
    /// in a notification that wakes Claude for another turn, so the
    /// BenCode turn stays open until they are done.
    background: Vec<BackgroundTask>,
    /// The subagents among them, by task id.
    agents: HashMap<String, AgentTask>,
    /// Rows shown for commands still running when Claude yielded, by task id.
    background_rows: HashMap<String, String>,
    /// Claude yielded (its `result`) with how the turn went; the turn ends
    /// with it once nothing runs in the background.
    yielded: Option<DoneStatus>,
    /// Claude has yielded once in this process: the prompt has its answer.
    answered: bool,
    /// A finished task or steered follow-up should wake Claude for another
    /// turn before this deadline.
    awaiting_resume_until: Option<Instant>,
    /// A task finished while Claude was still working: its notification
    /// waits in Claude's queue and wakes it once it yields.
    wake_queued: bool,
    /// Tracks whether a steered follow-up still needs a follow-up turn.
    steer_wait: SteerWait,
    /// What finished subagents reported, held until Claude picks back up.
    task_notes: Vec<String>,
    /// The last list sent as `AgentEvent::Background`.
    background_sent: Vec<String>,
    /// The model last reported for each subagent, by its Agent call.
    agent_models: HashMap<String, String>,
    finished: bool,
}

impl LineParser for ClaudeParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(rec) = serde_json::from_str::<Value>(line.trim()) else {
            if !line.trim().is_empty() {
                log::debug!("claude: non-JSON stdout line: {line}");
            }
            return Vec::new();
        };
        let mut events = Vec::new();
        // Subagent traffic belongs to the parent's Agent call, not the transcript.
        if is_subagent_message(&rec) {
            self.on_subagent(&rec, &mut events);
            return events;
        }
        if self.on_task_lifecycle(&rec, &mut events) {
            return events;
        }

        self.announce_session(&rec, &mut events);
        match str_field(&rec, "type") {
            Some("stream_event") => {
                self.note_turn_started(&mut events);
                self.on_stream_event(&rec, &mut events);
            }
            Some("assistant") => {
                self.note_turn_started(&mut events);
                self.on_assistant(&rec, &mut events);
            }
            Some("user") => self.on_user(&rec, &mut events),
            Some("control_request") => on_control_request(&rec, &mut events),
            Some("control_cancel_request") => {
                if let Some(request_id) = str_field(&rec, "request_id") {
                    events.push(AgentEvent::PermissionCancelled {
                        request_id: request_id.to_string(),
                    });
                }
            }
            Some("tool_progress") => self.on_tool_progress(&rec, &mut events),
            // A resumed session whose background tasks died with the last
            // process (Stop, quit) first answers their notifications in a
            // turn of its own, before the prompt: that `result` is not ours.
            // A limit reported for that turn is not the prompt's.
            Some("result") if !self.answered && is_notification_result(&rec) => {
                self.rate_limited = None;
                log::debug!("claude: skipped a task notification's result before the prompt");
            }
            Some("result") => {
                let status = on_result(&rec, self.rate_limited.take(), &mut events);
                self.yielded = Some(status);
                self.answered = true;
                self.note_yielded(status);
                self.maybe_finish(&mut events);
                self.show_background_rows(&mut events);
                self.sync_background(&mut events);
            }
            Some("system") if str_field(&rec, "subtype") == Some("init") => {
                self.note_turn_started(&mut events);
            }
            Some("rate_limit_event") => {
                if let Some(limit) = usage_limit_from_rate_limit_event(&rec) {
                    self.rate_limited = Some(limit);
                }
            }
            // MonoCode `compactionConfirmed`.
            Some("system") if str_field(&rec, "subtype") == Some("compact_boundary") => {
                events.push(AgentEvent::Compacted {
                    tokens_after: rec
                        .pointer("/compact_metadata/post_tokens")
                        .and_then(Value::as_u64),
                });
            }
            _ => {}
        }
        events
    }

    fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    fn steer(&mut self, id: u64, prompt: &str, attachments: &[Attachment]) {
        let uuid = steer_uuid(id);
        self.replies.push(steer_message(prompt, attachments, &uuid));
        self.tracked_steers.push(TrackedSteer {
            id,
            uuid,
            replayed: false,
        });
        self.steer_wait = SteerWait::Pending;
        if self.yielded.is_some() {
            self.arm_resume(RESUME_GRACE);
        }
    }

    fn tracks_steer_outcomes(&self) -> bool {
        true
    }

    fn take_steer_outcomes(&mut self) -> Vec<(u64, bool)> {
        std::mem::take(&mut self.steer_outcomes)
    }

    fn on_steer_write_failed(&mut self, id: u64) -> Vec<AgentEvent> {
        self.tracked_steers.retain(|steer| steer.id != id);
        let mut events = Vec::new();
        if self.tracked_steers.is_empty() && self.steer_wait == SteerWait::Pending {
            self.steer_wait = SteerWait::None;
            if self.yielded.is_some()
                && !self.woken_by_task
                && self.background.is_empty()
                && self.agents.is_empty()
            {
                self.awaiting_resume_until = None;
                self.maybe_finish(&mut events);
                self.sync_background(&mut events);
            }
        }
        events
    }

    fn incomplete_eof_error(&self) -> Option<String> {
        (!self.answered && self.seen_messages.is_empty() && self.tools.is_empty())
            .then(|| "Claude exited before answering the prompt.".into())
    }

    fn quiet_limit(&self) -> Option<Duration> {
        let until = self.awaiting_resume_until?;
        Some(until.saturating_duration_since(Instant::now()))
    }

    /// A finished task or steered follow-up never woke Claude: let the turn go.
    fn on_quiet(&mut self) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if self.awaiting_resume_until.take().is_some() {
            self.maybe_finish(&mut events);
            self.sync_background(&mut events);
        }
        events
    }
}

impl ClaudeParser {
    fn on_user(&mut self, rec: &Value, events: &mut Vec<AgentEvent>) {
        let results = tool_results(rec);
        if results.is_empty() {
            // `--replay-user-messages` re-emits each stdin user message once
            // Claude has actually read it.
            self.saw_user_replay = true;
            let mut matched = false;
            if let Some(uuid) = str_field(rec, "uuid") {
                for steer in &mut self.tracked_steers {
                    if steer.uuid == uuid {
                        steer.replayed = true;
                        matched = true;
                    }
                }
            }
            if matched && self.yielded.is_some() {
                // Keep the resume deadline armed until Claude emits a follow-up
                // model record (`stream_event`/`assistant`) so echoing the UUID
                // alone cannot confirm a steer or hang the turn indefinitely.
                self.arm_resume(RESUME_GRACE);
            }
            return;
        }
        // `tool_use_result` describes the record's one result; a record
        // holding several cannot say whose it is.
        let mut patch = rec
            .get("tool_use_result")
            .filter(|_| results.len() == 1)
            .and_then(EditPatch::from_claude);
        for (id, output, success) in results {
            let agent = self
                .tools
                .get(&id)
                .is_some_and(|(name, _)| is_agent_tool(name));
            // A backgrounded run's result only says it launched; its report
            // comes with the notification.
            if agent && self.is_backgrounded_agent(&id) {
                continue;
            }
            events.push(AgentEvent::ToolCallFinish {
                id: id.clone(),
                output,
                success,
                patch: patch.take().filter(|_| success),
            });
            if agent {
                self.settle_inline_agent(&id, events);
            }
        }
    }

    fn announce_session(&mut self, rec: &Value, events: &mut Vec<AgentEvent>) {
        if self.session_announced || str_field(rec, "type") == Some("stream_event") {
            return;
        }
        if let Some(id) = str_field(rec, "session_id").filter(|id| !id.is_empty()) {
            self.session_announced = true;
            events.push(AgentEvent::SessionStarted {
                provider_session_id: id.to_string(),
                started_over: false,
            });
        }
    }

    fn note_new_assistant_message(&mut self) {
        let mut confirmed_any = false;
        self.tracked_steers.retain(|steer| {
            if steer.replayed {
                self.steer_outcomes.push((steer.id, true));
                confirmed_any = true;
                false
            } else {
                true
            }
        });
        if confirmed_any && self.tracked_steers.is_empty() && self.steer_wait == SteerWait::Pending
        {
            self.steer_wait = if self.in_followup_turn {
                SteerWait::None
            } else {
                SteerWait::MaybeFolded
            };
        }
    }

    fn on_stream_event(&mut self, rec: &Value, events: &mut Vec<AgentEvent>) {
        let Some(event) = rec.get("event") else {
            return;
        };
        match str_field(event, "type") {
            Some("message_start") => {
                let id = event
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .map(String::from);
                if id
                    .as_ref()
                    .is_none_or(|id| self.seen_messages.insert(id.clone()))
                {
                    self.note_new_assistant_message();
                }
                self.current_stream_message = id;
            }
            Some("content_block_delta") => {
                let Some(delta) = event.get("delta") else {
                    return;
                };
                match str_field(delta, "type") {
                    Some("text_delta") => {
                        if let Some(text) = str_field(delta, "text").filter(|t| !t.is_empty()) {
                            if let Some(id) = &self.current_stream_message {
                                self.streamed_messages.insert(id.clone());
                            }
                            events.push(AgentEvent::TextDelta(text.to_string()));
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = str_field(delta, "thinking").filter(|t| !t.is_empty()) {
                            events.push(AgentEvent::ThinkingDelta(text.to_string()));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn on_assistant(&mut self, rec: &Value, events: &mut Vec<AgentEvent>) {
        let Some(message) = rec.get("message") else {
            return;
        };
        if str_field(message, "id").is_none_or(|id| self.seen_messages.insert(id.to_string())) {
            self.note_new_assistant_message();
        }
        let already_streamed =
            str_field(message, "id").is_some_and(|id| self.streamed_messages.contains(id));
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            return;
        };

        for block in content {
            match str_field(block, "type") {
                Some("text") if !already_streamed => {
                    if let Some(text) = str_field(block, "text").filter(|t| !t.is_empty()) {
                        events.push(AgentEvent::TextDelta(text.to_string()));
                    }
                }
                Some("tool_use") => {
                    let Some(id) = str_field(block, "id") else {
                        continue;
                    };
                    if self.tools.contains_key(id) {
                        continue;
                    }
                    let name = str_field(block, "name").unwrap_or("tool").to_string();
                    let input = block.get("input").cloned().unwrap_or(Value::Null);
                    self.tools
                        .insert(id.to_string(), (name.clone(), input.clone()));
                    if is_agent_tool(&name) {
                        self.agent_calls.push(id.to_string());
                    }
                    events.push(AgentEvent::ToolCallStart {
                        id: id.to_string(),
                        name,
                        input,
                    });
                }
                _ => {}
            }
        }
    }
}

/// The `tool_result` blocks of a `user` record: call id, text, success.
pub(crate) fn tool_results(rec: &Value) -> Vec<(String, String, bool)> {
    let Some(content) = rec.pointer("/message/content").and_then(Value::as_array) else {
        return Vec::new();
    };
    content
        .iter()
        .filter(|b| str_field(b, "type") == Some("tool_result"))
        .filter_map(|block| {
            let id = str_field(block, "tool_use_id")?;
            let failed = block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some((
                id.to_string(),
                tool_result_text(block.get("content")),
                !failed,
            ))
        })
        .collect()
}

/// `tool_result.content` is either a string or a list of content blocks.
fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| str_field(item, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn on_control_request(rec: &Value, events: &mut Vec<AgentEvent>) {
    let Some(request) = rec.get("request") else {
        return;
    };
    if str_field(request, "subtype") != Some("can_use_tool") {
        return;
    }
    let Some(request_id) = str_field(rec, "request_id") else {
        return;
    };
    let tool = str_field(request, "tool_name")
        .unwrap_or("tool")
        .to_string();
    let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
    events.push(AgentEvent::PermissionRequest(PermissionRequest {
        request_id: request_id.to_string(),
        description: summarize_tool_input(&tool, &input),
        tool,
        input,
    }));
}

/// MonoCode `usageLimitFromRateLimitEvent`: a refusal outside overage,
/// with its reset time (seconds → ms) when given.
fn usage_limit_from_rate_limit_event(rec: &Value) -> Option<Option<i64>> {
    let info = rec.get("rate_limit_info")?;
    if str_field(info, "status") != Some("rejected")
        || info.get("isUsingOverage") == Some(&Value::Bool(true))
    {
        return None;
    }
    Some(
        info.get("resetsAt")
            .and_then(Value::as_i64)
            .map(|secs| secs * 1000),
    )
}

/// MonoCode `isUsageLimitResult`: Claude also ends a limited turn with the
/// limit as its error text.
fn is_usage_limit_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("usage limit reached")
        || lower.contains("hit your limit")
        || lower.contains("hit your usage limit")
}

/// MonoCode `contextFromResult`: the top-level `usage` sums every
/// iteration of the turn, so the last of `usage.iterations` is what sits in
/// the window; `modelUsage` carries the window itself.
fn context_from_result(rec: &Value, usage: &Value) -> AgentEvent {
    let last = usage
        .get("iterations")
        .and_then(Value::as_array)
        .and_then(|iterations| iterations.last())
        .unwrap_or(usage);
    let field = |name: &str| last.get(name).and_then(Value::as_u64).unwrap_or(0);
    let input_tokens = field("input_tokens")
        + field("cache_read_input_tokens")
        + field("cache_creation_input_tokens");
    let output_tokens = field("output_tokens");
    let context_window = rec
        .get("modelUsage")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|models| models.values())
        .filter_map(|model| model.get("contextWindow").and_then(Value::as_u64))
        .filter(|window| *window > 0)
        .max();
    AgentEvent::Usage {
        input_tokens,
        output_tokens,
        total_tokens: input_tokens + output_tokens,
        context_window,
    }
}

/// A `result` closing a turn Claude ran for task notifications alone.
fn is_notification_result(rec: &Value) -> bool {
    rec.pointer("/origin/kind").and_then(Value::as_str) == Some("task-notification")
}

/// Folds Claude's `result` in; how its turn went. The BenCode turn ends
/// with it only once nothing runs in the background (`maybe_finish`).
fn on_result(
    rec: &Value,
    rate_limited: Option<Option<i64>>,
    events: &mut Vec<AgentEvent>,
) -> DoneStatus {
    if let Some(usage) = rec.get("usage") {
        let field = |name: &str| usage.get(name).and_then(Value::as_u64).unwrap_or(0);
        events.push(context_from_result(rec, usage));
        let output_tokens = field("output_tokens");
        // MonoCode `turnMetricsFromResult`.
        let (input, read, write) = (
            field("input_tokens"),
            field("cache_read_input_tokens"),
            field("cache_creation_input_tokens"),
        );
        let cache_reported = usage.get("cache_read_input_tokens").is_some()
            || usage.get("cache_creation_input_tokens").is_some();
        if let Some(metrics) = TurnMetrics::from_counts(
            input,
            output_tokens,
            read,
            write,
            cache_reported.then_some(input + read + write),
        ) {
            events.push(AgentEvent::TurnMetrics(metrics));
        }
    }

    let is_error = rec
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if is_error {
        let errors = rec.get("errors").and_then(Value::as_array);
        // MonoCode `turnStatusFromResult`: a `success` result has already
        // streamed its text (a usage limit, say) as the reply, so only the
        // other subtypes add a notice.
        if str_field(rec, "subtype") != Some("success") {
            let message = errors
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .find(|e| !e.starts_with("[ede_diagnostic]"))
                .or_else(|| str_field(rec, "result"))
                .or_else(|| str_field(rec, "subtype"))
                .unwrap_or("Claude reported an error");
            events.push(AgentEvent::Error(message.to_string()));
        }
        let limited_text = str_field(rec, "result").is_some_and(is_usage_limit_text)
            || errors
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(is_usage_limit_text);
        if let Some(resets_at) = rate_limited.or(limited_text.then_some(None)) {
            events.push(AgentEvent::UsageLimited { resets_at });
        }
        DoneStatus::Failed
    } else {
        DoneStatus::Completed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{AgentStep, StepKind};

    fn parse_all(lines: &[&str]) -> Vec<AgentEvent> {
        let mut parser = ClaudeParser::default();
        lines
            .iter()
            .flat_map(|line| parser.parse_line(line))
            .collect()
    }

    fn request(policy: PermissionPolicy) -> SpawnRequest {
        SpawnRequest {
            harness: crate::harness::HarnessKind::Claude,
            cwd: "/tmp".into(),
            prompt: "hi".into(),
            model: Some("opus".into()),
            permission: policy,
            resume_id: Some("sess-1".into()),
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

    #[test]
    fn standing_instructions_go_to_the_system_prompt() {
        let plain = build_args(&request(PermissionPolicy::Ask), None);
        assert!(!plain.contains(&"--append-system-prompt".into()));
        let req = SpawnRequest {
            system_prompt: Some("You are Pip.".into()),
            ..request(PermissionPolicy::Ask)
        };
        let args = build_args(&req, None);
        let at = args
            .iter()
            .position(|a| a == "--append-system-prompt")
            .unwrap();
        assert_eq!(args[at + 1], "You are Pip.");
    }

    #[test]
    fn offered_mcp_servers_go_in_one_config() {
        assert!(
            !build_args(&request(PermissionPolicy::Ask), None).contains(&"--mcp-config".into())
        );
        let mut req = SpawnRequest {
            mcp_servers: vec![
                crate::mcp::McpLaunch {
                    name: "bencode-browser".into(),
                    command: "/bin/bencode".into(),
                    args: vec!["--browser-mcp".into(), "/tmp/b.sock".into()],
                },
                crate::mcp::McpLaunch {
                    name: "bencode-backlog".into(),
                    command: "/bin/bencode".into(),
                    args: vec!["--backlog-mcp".into()],
                },
            ],
            ..request(PermissionPolicy::Ask)
        };
        let args = build_args(&req, None);
        let at = args.iter().position(|a| a == "--mcp-config").unwrap();
        let config: serde_json::Value = serde_json::from_str(&args[at + 1]).unwrap();
        assert_eq!(
            config["mcpServers"]["bencode-browser"],
            serde_json::json!({
                "type": "stdio",
                "command": "/bin/bencode",
                "args": ["--browser-mcp", "/tmp/b.sock"],
            })
        );
        assert_eq!(
            config["mcpServers"]["bencode-backlog"]["args"],
            serde_json::json!(["--backlog-mcp"])
        );
        // The flag takes several values: an option must follow it.
        assert!(args[at + 2].starts_with("--"));
        assert!(!args.contains(&"--allowedTools".into()));

        req.mcp_servers.push(crate::mcp::McpLaunch {
            name: crate::mcp::COMPUTER_SERVER.into(),
            command: "/bin/bencode".into(),
            args: vec!["--computer-use-mcp".into(), "/tmp/b.sock".into()],
        });
        assert!(
            build_args(&req, None)
                .windows(2)
                .any(|pair| { pair == ["--allowedTools", "mcp__bencode-computer__*"] })
        );
    }

    #[test]
    fn another_account_gets_the_shared_servers_beside_the_browser() {
        let req = SpawnRequest {
            mcp_servers: vec![crate::mcp::McpLaunch {
                name: "bencode-browser".into(),
                command: "/bin/bencode".into(),
                args: vec![],
            }],
            ..request(PermissionPolicy::Ask)
        };
        let shared = std::path::Path::new("/profile/bencode-mcp.json");
        let args = build_args(&req, Some(shared));
        let at = args.iter().position(|a| a == "--mcp-config").unwrap();
        assert_eq!(args[at + 1], "/profile/bencode-mcp.json");
        assert!(args[at + 2].contains("bencode-browser"));
        assert!(args[at + 3].starts_with("--"));
        assert_eq!(args.iter().filter(|a| *a == "--mcp-config").count(), 1);
    }

    #[test]
    fn args_use_stream_json_protocol_and_map_policy() {
        let ask = build_args(&request(PermissionPolicy::Ask), None);
        assert!(
            ask.windows(2)
                .any(|w| w == ["--input-format", "stream-json"])
        );
        assert!(
            ask.windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"])
        );
        assert!(ask.windows(2).any(|w| w == ["--model", "opus"]));
        assert!(ask.windows(2).any(|w| w == ["--resume", "sess-1"]));
        assert!(
            !ask.contains(&"hi".to_string()),
            "prompt must go over stdin, not argv"
        );

        let mut no_hooks = request(PermissionPolicy::Ask);
        no_hooks.disable_hooks = true;
        let no_hooks = build_args(&no_hooks, None);
        assert!(
            no_hooks
                .windows(2)
                .any(|w| w == ["--settings", r#"{"disableAllHooks":true}"#])
        );
        assert!(!ask.contains(&"--settings".to_string()));

        let mut tuned = request(PermissionPolicy::Ask);
        tuned.settings = [("effort", "ultracode"), ("fast", "true"), ("context", "1m")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let tuned_args = build_args(&tuned, None);
        assert!(tuned_args.windows(2).any(|w| w == ["--effort", "xhigh"]));
        assert!(tuned_args.windows(2).any(|w| w == ["--model", "opus[1m]"]));
        assert!(
            tuned_args
                .windows(2)
                .any(|w| w == ["--settings", r#"{"fastMode":true,"ultracode":true}"#])
        );
        tuned.settings.insert("effort".into(), "ultrathink".into());
        assert!(!build_args(&tuned, None).contains(&"--effort".to_string()));
        assert_eq!(prompt_with_effort(&tuned), "Ultrathink:\nhi");

        let auto = build_args(&request(PermissionPolicy::AutoApprove), None);
        assert!(
            auto.windows(2)
                .any(|w| w == ["--permission-mode", "bypassPermissions"])
        );
        assert!(auto.contains(&"--allow-dangerously-skip-permissions".to_string()));
        assert!(
            auto.windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"])
        );
        assert!(
            ask.windows(2)
                .any(|w| w == ["--permission-mode", "default"])
        );
        let edits = build_args(&request(PermissionPolicy::AcceptEdits), None);
        assert!(
            edits
                .windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"])
        );
    }

    #[test]
    fn streamed_text_is_not_duplicated_by_assistant_snapshot() {
        let events = parse_all(&[
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}},"parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}},"parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}},"parent_tool_use_id":null}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hello"}]},"parent_tool_use_id":null,"session_id":"s1"}"#,
        ]);
        assert_eq!(
            events,
            vec![
                AgentEvent::SessionStarted {
                    provider_session_id: "s1".into(),
                    started_over: false
                },
                AgentEvent::TextDelta("Hel".into()),
                AgentEvent::TextDelta("lo".into()),
            ]
        );
    }

    #[test]
    fn tool_use_and_result_round_trip() {
        let events = parse_all(&[
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"echo hi"}}]},"parent_tool_use_id":null}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"echo hi"}}]},"parent_tool_use_id":null}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"hi"}],"is_error":false}]},"parent_tool_use_id":null}"#,
        ]);
        assert_eq!(
            events,
            vec![
                AgentEvent::ToolCallStart {
                    id: "t1".into(),
                    name: "Bash".into(),
                    input: json!({"command": "echo hi"})
                },
                AgentEvent::ToolCallFinish {
                    id: "t1".into(),
                    output: "hi".into(),
                    success: true,
                    patch: None,
                },
            ]
        );
    }

    #[test]
    fn subagent_messages_are_ignored() {
        let events = parse_all(&[
            r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"inner"}]},"parent_tool_use_id":"task-1"}"#,
        ]);
        assert!(events.is_empty());
    }

    /// A Read, an Edit and a Write, recorded from Claude Code 2.1.
    const EDIT_TURN: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/claude_edit.jsonl"
    ));

    #[test]
    fn edits_finish_with_what_they_changed() {
        let lines: Vec<&str> = EDIT_TURN.lines().collect();
        let patches: Vec<(String, Option<EditPatch>)> = parse_all(&lines)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCallFinish { id, patch, .. } => Some((id, patch)),
                _ => None,
            })
            .collect();
        assert_eq!(patches.len(), 3);
        // The Read changed nothing.
        assert_eq!(patches[0], ("toolu_01KGamrKViHcf4uRjEEuyqAa".into(), None));
        let edit = patches[1].1.as_ref().expect("the Edit's patch");
        assert_eq!((edit.added, edit.removed, edit.created), (2, 1, false));
        assert_eq!(
            edit.hunks[0].lines,
            [
                " line one",
                "-line two",
                "+LINE 2",
                "+line 2b",
                " line three",
                " line four"
            ]
        );
        let write = patches[2].1.as_ref().expect("the Write's patch");
        assert!(write.created);
        assert_eq!(write.hunks[0].lines, ["+hi"]);
    }

    /// A run in the background, recorded from Claude Code 2.1: Claude
    /// launches it, says "waiting" and yields; the run's notification wakes
    /// it for a second turn in the same process.
    const BACKGROUND_AGENT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/claude_background_agent.jsonl"
    ));
    const AGENT_CALL: &str = "toolu_01FC4pYrE6VwX8WNYBuZzhe9";

    #[test]
    fn a_background_subagent_holds_the_turn_until_claude_reports_back() {
        let lines: Vec<&str> = BACKGROUND_AGENT.lines().collect();
        let events = parse_all(&lines);
        let done: Vec<usize> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, AgentEvent::Done(_)))
            .map(|(ix, _)| ix)
            .collect();
        // Once, after the second turn's answer.
        assert_eq!(done.len(), 1);
        assert_eq!(
            events.last(),
            Some(&AgentEvent::Done(DoneStatus::Completed))
        );
        let answer = events
            .iter()
            .position(|e| matches!(e, AgentEvent::TextDelta(t) if t.starts_with("The subagent")))
            .expect("the follow-up answer");
        assert!(answer < done[0]);

        let waits: Vec<&Vec<String>> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Background(tasks) => Some(tasks),
                _ => None,
            })
            .collect();
        assert_eq!(waits, [&vec!["Count files".to_string()], &Vec::new()]);

        // The launch receipt never settles the row; the run's end does,
        // and its report lands on it.
        let finishes: Vec<&String> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCallFinish { id, output, .. } if id == AGENT_CALL => Some(output),
                _ => None,
            })
            .collect();
        assert!(
            !finishes
                .iter()
                .any(|out| out.contains("Async agent launched"))
        );
        assert!(finishes.last().unwrap().starts_with("There are 17 entries"));
        // What it reported is noted in the trail before Claude picks back up.
        let note = events
            .iter()
            .position(|e| matches!(e, AgentEvent::Status(_)))
            .expect("a note");
        assert!(note < answer);
    }

    #[test]
    fn a_subagent_mirrors_its_steps_onto_its_agent_call() {
        let lines: Vec<&str> = BACKGROUND_AGENT.lines().collect();
        let events = parse_all(&lines);
        let steps: Vec<&AgentStep> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::AgentStep { call_id, step } => {
                    assert_eq!(call_id, AGENT_CALL);
                    Some(step)
                }
                _ => None,
            })
            .collect();
        let bash: Vec<&&AgentStep> = steps
            .iter()
            .filter(|s| s.id == "toolu_01GaA1Dh6jEFHDY36ZyhPapR")
            .collect();
        assert_eq!(bash[0].kind, StepKind::Tool);
        assert_eq!(bash[0].text, "ls / | wc -l; ls /");
        assert_eq!(bash[0].tool_name.as_deref(), Some("Bash"));
        assert_eq!(bash.last().unwrap().status.as_deref(), Some("completed"));
        assert!(
            steps
                .iter()
                .any(|s| s.kind == StepKind::Message && s.text.contains("17 entries"))
        );
        assert!(events.contains(&AgentEvent::AgentModel {
            call_id: AGENT_CALL.into(),
            model: "claude-haiku-5-5".into(),
        }));
        // None of the run's prose joins the parent transcript.
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::TextDelta(t) if t.contains("There are 17")))
        );
    }

    #[test]
    fn an_inline_subagent_ends_with_the_turn() {
        let events = parse_all(&[
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"a1","name":"Agent","input":{"description":"Explore"}}]}}"#,
            r#"{"type":"system","subtype":"task_started","task_id":"t1","tool_use_id":"a1","description":"Explore","task_type":"local_agent"}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a1","content":"Auth lives in src/auth."}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        ]);
        assert_eq!(
            events.last(),
            Some(&AgentEvent::Done(DoneStatus::Completed))
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::Background(_)))
        );
    }

    #[test]
    fn a_resume_after_dead_background_agents_waits_for_the_prompt() {
        // Claude 2.1.299 resuming a session stopped with two agents running.
        let events = parse_all(&[
            r#"{"type":"system","subtype":"task_notification","task_id":"t1","status":"failed","summary":"Background agent \"Explore\" didn't finish before the previous session ended"}"#,
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":"","origin":{"kind":"task-notification"},"session_id":"s1"}"#,
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
        ]);
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));

        let events = parse_all(&[
            r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":"","origin":{"kind":"task-notification"}}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"ok"}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#,
        ]);
        assert_eq!(
            events.last(),
            Some(&AgentEvent::Done(DoneStatus::Completed))
        );
    }

    #[test]
    fn a_background_command_gets_a_row_and_a_quiet_wake_lets_the_turn_go() {
        let mut parser = ClaudeParser::default();
        let mut events: Vec<AgentEvent> = [
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"b","name":"Bash","input":{"command":"sleep 30","run_in_background":true}}]}}"#,
            r#"{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"b","description":"Wait","task_type":"local_bash"}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":"Command running in background with ID: b1"}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        ]
        .iter()
        .flat_map(|line| parser.parse_line(line))
        .collect();
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::ToolCallStart { id, name, .. } if id == "background:b1" && name == "Bash")
        ));
        assert_eq!(parser.quiet_limit(), None);

        events = parser.parse_line(
            r#"{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"b","status":"completed","summary":"done (exit 0)"}"#,
        );
        assert!(events.contains(&AgentEvent::ToolCallFinish {
            id: "background:b1".into(),
            output: "done (exit 0)".into(),
            success: true,
            patch: None,
        }));
        assert!(events.contains(&AgentEvent::Background(Vec::new())));
        // Claude is about to be woken; the turn waits for it, not for good.
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));
        assert!(parser.quiet_limit().is_some_and(|d| d <= RESUME_GRACE));
        assert_eq!(
            parser.on_quiet(),
            vec![AgentEvent::Done(DoneStatus::Completed)]
        );
    }

    /// Two runs in the background: the second finishes while Claude is
    /// still answering the first's report, so its notification waits in
    /// Claude's queue and wakes it only after that answer's result.
    #[test]
    fn a_run_finishing_mid_turn_holds_the_turn_for_its_wake() {
        let mut parser = ClaudeParser::default();
        let events: Vec<AgentEvent> = [
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"a","name":"Agent","input":{"description":"Survey","run_in_background":true}},{"type":"tool_use","id":"b","name":"Agent","input":{"description":"Trace","run_in_background":true}}]}}"#,
            r#"{"type":"system","subtype":"task_started","task_id":"ta","tool_use_id":"a","description":"Survey","task_type":"local_agent"}"#,
            r#"{"type":"system","subtype":"task_started","task_id":"tb","tool_use_id":"b","description":"Trace","task_type":"local_agent"}"#,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
            r#"{"type":"system","subtype":"task_notification","task_id":"ta","tool_use_id":"a","status":"completed","summary":"Survey done"}"#,
            r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Got the survey."}]}}"#,
            r#"{"type":"system","subtype":"task_notification","task_id":"tb","tool_use_id":"b","status":"completed","summary":"Trace done"}"#,
            r#"{"type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"Waiting for the trace."}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        ]
        .iter()
        .flat_map(|line| parser.parse_line(line))
        .collect();
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));
        assert!(parser.quiet_limit().is_some());

        let events: Vec<AgentEvent> = [
            r#"{"type":"assistant","message":{"id":"m4","content":[{"type":"text","text":"Here is the story."}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        ]
        .iter()
        .flat_map(|line| parser.parse_line(line))
        .collect();
        assert_eq!(
            events.last(),
            Some(&AgentEvent::Done(DoneStatus::Completed))
        );
    }

    #[test]
    fn can_use_tool_becomes_permission_request_and_reply_matches_protocol() {
        let events = parse_all(&[
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf build"}}}"#,
        ]);
        let [AgentEvent::PermissionRequest(req)] = events.as_slice() else {
            panic!("unexpected {events:?}");
        };
        assert_eq!(req.description, "rm -rf build");

        let allow: Value = serde_json::from_str(&permission_response(req, true)).unwrap();
        assert_eq!(allow["type"], "control_response");
        assert_eq!(allow["response"]["request_id"], "r1");
        assert_eq!(allow["response"]["response"]["behavior"], "allow");
        assert_eq!(
            allow["response"]["response"]["updatedInput"]["command"],
            "rm -rf build"
        );

        let deny: Value = serde_json::from_str(&permission_response(req, false)).unwrap();
        assert_eq!(deny["response"]["response"]["behavior"], "deny");

        let cancelled = parse_all(&[r#"{"type":"control_cancel_request","request_id":"r1"}"#]);
        assert_eq!(
            cancelled,
            vec![AgentEvent::PermissionCancelled {
                request_id: "r1".into(),
            }]
        );
    }

    #[test]
    fn a_refused_turn_reports_the_usage_limit() {
        let events = parse_all(&[
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1791098400,"isUsingOverage":false}}"#,
            r#"{"type":"result","subtype":"success","is_error":true,"result":"You've hit your session limit"}"#,
        ]);
        assert!(events.contains(&AgentEvent::UsageLimited {
            resets_at: Some(1_791_098_400_000)
        }));
        // Its text came as the reply; no notice repeats it.
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Error(_))));
        // An allowed rate-limit event changes nothing.
        let allowed = parse_all(&[
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}"#,
            r#"{"type":"result","is_error":false}"#,
        ]);
        assert!(
            !allowed
                .iter()
                .any(|e| matches!(e, AgentEvent::UsageLimited { .. }))
        );
        let by_text = parse_all(&[
            r#"{"type":"result","is_error":true,"result":"Claude AI usage limit reached|1791098400"}"#,
        ]);
        assert!(by_text.contains(&AgentEvent::UsageLimited { resets_at: None }));
    }

    #[test]
    fn a_limit_on_the_replayed_notification_turn_is_not_the_prompts() {
        let events = parse_all(&[
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1791098400}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":"","origin":{"kind":"task-notification"}}"#,
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Something else went wrong"}"#,
        ]);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::UsageLimited { .. }))
        );
        assert!(events.contains(&AgentEvent::Error("Something else went wrong".into())));
    }

    #[test]
    fn compaction_is_confirmed_with_the_tokens_left() {
        let events = parse_all(&[
            r#"{"type":"system","subtype":"compact_boundary","session_id":"s","compact_metadata":{"trigger":"manual","pre_tokens":22791,"post_tokens":1289}}"#,
        ]);
        assert!(events.contains(&AgentEvent::Compacted {
            tokens_after: Some(1289)
        }));
    }

    #[test]
    fn result_context_is_the_last_iteration_in_the_cli_window() {
        let events = parse_all(&[
            r#"{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":30,"cache_read_input_tokens":300000,"output_tokens":900,"iterations":[{"input_tokens":10,"cache_read_input_tokens":100000,"output_tokens":400},{"input_tokens":20,"cache_read_input_tokens":200000,"output_tokens":500}]},"modelUsage":{"claude-haiku-5-5":{"contextWindow":200000},"claude-opus-5-5":{"contextWindow":1000000}}}"#,
        ]);
        assert_eq!(
            events[0],
            AgentEvent::Usage {
                input_tokens: 200_020,
                output_tokens: 500,
                total_tokens: 200_520,
                context_window: Some(1_000_000),
            }
        );
    }

    #[test]
    fn result_reports_usage_and_done() {
        let ok = parse_all(&[
            r#"{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":10,"cache_read_input_tokens":90,"output_tokens":5}}"#,
        ]);
        assert_eq!(
            ok,
            vec![
                AgentEvent::Usage {
                    input_tokens: 100,
                    output_tokens: 5,
                    total_tokens: 105,
                    context_window: None,
                },
                AgentEvent::TurnMetrics(TurnMetrics {
                    input_tokens: Some(10),
                    output_tokens: Some(5),
                    cache_read_tokens: Some(90),
                    cache_write_tokens: None,
                    cache_hit_percent: Some(90.0),
                }),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );

        let failed =
            parse_all(&[r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#]);
        assert_eq!(
            failed,
            vec![
                AgentEvent::Error("error_max_turns".into()),
                AgentEvent::Done(DoneStatus::Failed)
            ]
        );
    }

    #[test]
    fn steer_near_turn_end_holds_turn_open_for_follow_up_turn() {
        let mut parser = ClaudeParser::default();
        // Turn 1 replays initial user message and streams its final response.
        let _ = parser.parse_line(
            r#"{"type":"user","uuid":"init-1","message":{"role":"user","content":"status?"}}"#,
        );
        let _ = parser.parse_line(
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#,
        );
        let _ = parser.parse_line(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Commit and push?"}}}"#,
        );
        // User steers before turn 1 emits `result`.
        parser.steer(1, "commit push", &[]);
        let sent = parser.take_replies();
        assert_eq!(sent.len(), 1);
        let sent_json: Value = serde_json::from_str(&sent[0]).unwrap();
        let steer_uuid = sent_json["uuid"].as_str().unwrap().to_string();
        assert!(parser.take_steer_outcomes().is_empty());

        // An un-replayed `message_start` (e.g. from the old prompt) must NEVER confirm the steer.
        let _ = parser.parse_line(
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1b"}}}"#,
        );
        assert!(parser.take_steer_outcomes().is_empty());

        // Turn 1 finishes: parser holds the turn open waiting for turn 2.
        let events = parser.parse_line(r#"{"type":"result","subtype":"success","is_error":false}"#);
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));
        assert!(parser.quiet_limit().is_some_and(|d| d <= RESUME_GRACE));
        assert!(parser.take_steer_outcomes().is_empty());

        // Turn 2 starts, replays the exact steer UUID, and answers it.
        let _ = parser.parse_line(r#"{"type":"system","subtype":"init","session_id":"s1"}"#);
        let replay = json!({
            "type": "user",
            "uuid": steer_uuid,
            "message": { "role": "user", "content": "commit push" }
        })
        .to_string();
        let _ = parser.parse_line(&replay);
        let events: Vec<AgentEvent> = [
            r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Pushed."}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        ]
        .iter()
        .flat_map(|line| parser.parse_line(line))
        .collect();
        assert_eq!(parser.take_steer_outcomes(), vec![(1, true)]);
        assert_eq!(
            events,
            vec![
                AgentEvent::TextDelta("Pushed.".into()),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );
    }

    #[test]
    fn unanswered_steer_that_never_wakes_claude_emits_no_confirmation_on_quiet() {
        let mut parser = ClaudeParser::default();
        let _ = parser.parse_line(
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Done?"}]}}"#,
        );
        parser.steer(1, "commit push", &[]);
        let _ = parser.take_replies();
        let events = parser.parse_line(r#"{"type":"result","subtype":"success","is_error":false}"#);
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));
        assert!(parser.take_steer_outcomes().is_empty());

        let quiet = parser.on_quiet();
        assert_eq!(quiet, vec![AgentEvent::Done(DoneStatus::Completed)]);
        // Never confirmed so `pump` leaves the steer ack dropped for app recovery.
        assert!(parser.take_steer_outcomes().is_empty());
    }

    #[test]
    fn mid_turn_steer_confirms_only_after_matching_uuid_replay_and_new_message() {
        let mut parser = ClaudeParser::default();
        let _ = parser.parse_line(
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"git status"}}]}}"#,
        );
        parser.steer(1, "also push", &[]);
        let sent = parser.take_replies();
        let sent_json: Value = serde_json::from_str(&sent[0]).unwrap();
        let steer_uuid = sent_json["uuid"].as_str().unwrap().to_string();

        // A new message BEFORE the steer UUID is replayed does NOT confirm it.
        let _ = parser.parse_line(
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m2"}}}"#,
        );
        assert!(parser.take_steer_outcomes().is_empty());

        // Claude replays our exact UUID and starts a new assistant message.
        let replay = json!({
            "type": "user",
            "uuid": steer_uuid,
            "message": { "role": "user", "content": "also push" }
        })
        .to_string();
        let _ = parser.parse_line(&replay);
        let _ = parser.parse_line(
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m3"}}}"#,
        );
        assert_eq!(parser.take_steer_outcomes(), vec![(1, true)]);

        // Turn 1's result pauses briefly in case `m3` didn't include the steer.
        let events = parser.parse_line(r#"{"type":"result","subtype":"success","is_error":false}"#);
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));
        assert!(
            parser
                .quiet_limit()
                .is_some_and(|d| d <= STEER_SETTLE_GRACE)
        );
        assert_eq!(
            parser.on_quiet(),
            vec![AgentEvent::Done(DoneStatus::Completed)]
        );
    }

    #[test]
    fn uuid_replay_after_result_keeps_deadline_until_followup_starts() {
        let mut parser = ClaudeParser::default();
        let _ = parser.parse_line(
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Done?"}]}}"#,
        );
        parser.steer(1, "commit push", &[]);
        let sent = parser.take_replies();
        let sent_json: Value = serde_json::from_str(&sent[0]).unwrap();
        let steer_uuid = sent_json["uuid"].as_str().unwrap().to_string();

        let _ = parser.parse_line(r#"{"type":"result","subtype":"success","is_error":false}"#);
        let replay = json!({
            "type": "user",
            "uuid": steer_uuid,
            "message": { "role": "user", "content": "commit push" }
        })
        .to_string();
        let _ = parser.parse_line(&replay);

        // Echoing the UUID refreshes the deadline but does NOT confirm the steer yet.
        assert!(parser.quiet_limit().is_some());
        assert!(parser.take_steer_outcomes().is_empty());

        // If Claude never follows up, quiet timeout closes the turn without ACKing.
        assert_eq!(
            parser.on_quiet(),
            vec![AgentEvent::Done(DoneStatus::Completed)]
        );
        assert!(parser.take_steer_outcomes().is_empty());
    }

    /// Drives the real `claude` CLI through a permission round-trip.
    /// Costs a few tokens, so it only runs with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_permission_round_trip() {
        let dir = std::env::temp_dir().join(format!("bencode-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("hello.txt");
        let req = SpawnRequest {
            harness: crate::harness::HarnessKind::Claude,
            cwd: dir.to_string_lossy().into_owned(),
            prompt: format!(
                "Use the Write tool to create {} containing exactly: hi",
                target.display()
            ),
            model: Some("haiku".into()),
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
        };
        let (handle, mut rx) = crate::harness::spawn(&req).unwrap();
        let events = crate::harness::runtime::runtime().block_on(async move {
            let mut seen = Vec::new();
            while let Some(event) = rx.recv().await {
                if let AgentEvent::PermissionRequest(request) = &event {
                    assert!(handle.respond_permission(request, true));
                }
                seen.push(event);
            }
            seen
        });

        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::SessionStarted { .. })),
            "{events:#?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::PermissionRequest(_))),
            "{events:#?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallFinish { success: true, .. })),
            "{events:#?}"
        );
        assert_eq!(
            events.last(),
            Some(&AgentEvent::Done(DoneStatus::Completed))
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap().trim(), "hi");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
