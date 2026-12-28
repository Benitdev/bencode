//! Coding-agent CLIs driven over stdio. `spawn` is the single entry point;
//! each provider module owns only its argv and its stdout parser.

pub mod account_identity;
pub mod accounts;
pub mod agy_accounts;
pub mod attachments;
pub use attachments::Attachment;
pub mod acp;
pub mod antigravity;
pub mod catalog;
pub mod claude;
pub mod codex;
pub mod discovery;
pub mod events;
pub mod grok;
pub mod handle;
pub mod login;
pub mod opencode;
pub mod patch;
pub mod probe;
pub mod process;
pub mod resolver;
pub mod runtime;
pub mod session_import;
pub mod session_purge;
pub mod updates;

pub use events::{
    AgentEvent, AgentStep, DoneStatus, PermissionRequest, StepKind, TaskItem, TaskStatus,
};
pub use handle::HarnessProcessHandle;
pub use resolver::{HarnessInfo, HarnessResolver};

use anyhow::{Result, bail};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::mcp::ATTACHMENT_PATHS;

pub type EventRx = mpsc::UnboundedReceiver<AgentEvent>;

const SUMMARY_MAX_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HarnessKind {
    Claude,
    Antigravity,
    Codex,
    Grok,
    OpenCode,
}

/// Every harness, in picker order.
pub const ALL_HARNESSES: [HarnessKind; 5] = [
    HarnessKind::Claude,
    HarnessKind::Antigravity,
    HarnessKind::Codex,
    HarnessKind::Grok,
    HarnessKind::OpenCode,
];

impl HarnessKind {
    /// Parses MonoCode's `sessions.harness` column.
    pub fn from_id(id: &str) -> Option<Self> {
        match id.to_ascii_lowercase().as_str() {
            "claude" => Some(Self::Claude),
            "antigravity" | "agy" => Some(Self::Antigravity),
            "codex" => Some(Self::Codex),
            "grok" => Some(Self::Grok),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    /// Its file edits arrive once they are on disk (Codex's `file_change`
    /// items, OpenCode's completed tool parts), so an edit's start cannot
    /// snapshot the file before it: the turn's start stands in.
    pub fn reports_edits_after_applying(self) -> bool {
        matches!(self, Self::Codex | Self::OpenCode)
    }

    /// When it cannot continue a thread's session it starts a new one
    /// (ACP's `session/resume`, then `session/load`, then `session/new`),
    /// so `SpawnRequest::fresh_prompt` is worth building for it.
    pub fn may_start_over(self) -> bool {
        matches!(self, Self::Antigravity | Self::Grok)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::Grok => "grok",
            Self::OpenCode => "opencode",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::Codex => "Codex",
            Self::Grok => "Grok Build",
            Self::OpenCode => "OpenCode",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PermissionPolicy {
    /// Run every tool without asking (MonoCode full-access).
    AutoApprove,
    /// Ask the user through `AgentEvent::PermissionRequest` where the harness
    /// supports it; otherwise fall back to the harness' sandboxed default
    /// (MonoCode supervised).
    Ask,
    /// Apply file edits without asking; ask for anything else.
    AcceptEdits,
    /// Let the harness' own reviewer approve or deny actions.
    Auto,
}

#[derive(Debug, Clone)]
pub struct SpawnRequest {
    pub harness: HarnessKind,
    pub cwd: String,
    pub prompt: String,
    /// CLI model id (already stripped of the `harness:` prefix).
    pub model: Option<String>,
    pub permission: PermissionPolicy,
    /// Provider session to continue, from a previous `SessionStarted`.
    pub resume_id: Option<String>,
    /// What to send instead of `prompt` when `resume_id` cannot be
    /// continued and the harness starts a new session: the message wrapped
    /// with a recap of the thread, so the new session does not begin blank.
    /// The harness then reports `SessionStarted { started_over: true }`.
    pub fresh_prompt: Option<String>,
    /// Claude only: run with `disableAllHooks` (MonoCode "Claude Code hooks" off).
    pub disable_hooks: bool,
    /// Files the user attached to this prompt.
    pub attachments: Vec<Attachment>,
    /// MonoCode Plan mode: review a plan before building.
    pub plan: bool,
    /// MonoCode `compactContext`: summarise the thread's older context
    /// instead of taking a turn. Claude does it for the `/compact` prompt
    /// itself; Grok Build has a request of its own for it.
    pub compact: bool,
    /// The thread's model settings (`effort`, `fast`, …), defaults filled in.
    pub settings: std::collections::BTreeMap<String, String>,
    /// The thread's account profile; None runs under the default one.
    pub account: Option<accounts::AccountProfile>,
    /// The MCP servers BenCode offers this turn's agent, beside the user's
    /// own: the in-app browser's while a browser tab is open
    /// (`app/browser.rs`), Backlog's while it is connected
    /// (`app/backlog.rs`).
    pub mcp_servers: Vec<crate::mcp::McpLaunch>,
    /// A local Computer Use MCP client proves it belongs to this turn.
    pub computer_turn: Option<String>,
    /// A local Browser MCP client proves it belongs to this interactive turn.
    pub browser_turn: Option<String>,
    /// BenCode's `app` CLI for this turn (MonoCode's `MONOCODE_APP_*`):
    /// a Mono's turns reach the app through it (`bencode app …`).
    pub app: Option<AppAccess>,
    /// Standing instructions for the system prompt rather than the message
    /// (a Bot's rules): Claude appends them (`--append-system-prompt`); a
    /// harness without system instructions never gets this set.
    pub system_prompt: Option<String>,
}

/// Where `bencode app` reaches the app, and the turn's credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppAccess {
    pub socket: String,
    pub token: String,
}

/// The variables `bencode app` reads.
pub const APP_SOCKET_ENV: &str = "BENCODE_APP_SOCKET";
pub const APP_TOKEN_ENV: &str = "BENCODE_APP_TOKEN";

/// The child's environment for `req.app`. A CLI that hands MCP servers an
/// environment of their own (ACP) gets only this: the turn's desktop
/// credential goes to the desktop server alone, not to every command the
/// agent runs.
pub(crate) fn app_env(req: &SpawnRequest) -> Vec<(String, String)> {
    req.app
        .iter()
        .flat_map(|app| {
            [
                (APP_SOCKET_ENV.to_string(), app.socket.clone()),
                (APP_TOKEN_ENV.to_string(), app.token.clone()),
            ]
        })
        .collect()
}

/// `app_env` plus the desktop credential, for a CLI whose MCP servers can
/// only inherit it from the CLI's own environment (Claude's inline config
/// would put it on argv; Codex and OpenCode pass named variables through).
pub(crate) fn app_env_with_computer(req: &SpawnRequest) -> Vec<(String, String)> {
    let mut env = app_env(req);
    env.extend(
        req.computer_turn
            .iter()
            .map(|token| (crate::mcp::COMPUTER_TURN_ENV.into(), token.clone())),
    );
    env.extend(
        req.browser_turn
            .iter()
            .map(|token| (crate::mcp::BROWSER_TURN_ENV.into(), token.clone())),
    );
    env
}

/// Starts a local turn, waiting while the CLI is found (which may ask a
/// copy its version), its profile set up and the process created: for a
/// caller off the UI thread (the host, a translation). Launch errors come
/// back here.
pub fn spawn(req: &SpawnRequest) -> Result<(HarnessProcessHandle, EventRx)> {
    let (launch, handle, events) = launch_for(req);
    start(req, launch)?;
    Ok((handle, events))
}

/// Starts a local turn without waiting: what `spawn` waits for runs on the
/// harness runtime, and a launch error arrives as `Error` then
/// `Done(Failed)`. The handle works at once: a stop before the process
/// exists means it is never started, a follow-up is sent once it is.
pub fn spawn_in_background(req: SpawnRequest) -> (HarnessProcessHandle, EventRx) {
    spawn_in_background_after(req, None)
}

/// Starts a local turn after its caller's optional preparation has finished.
/// The handle is available while preparation is still in progress.
pub fn spawn_in_background_after(
    req: SpawnRequest,
    ready: Option<oneshot::Receiver<()>>,
) -> (HarnessProcessHandle, EventRx) {
    let (launch, handle, events) = launch_for(&req);
    let start_turn = move || {
        let errors = launch.event_tx.clone();
        if let Err(err) = start(&req, launch) {
            let message = format!("Failed to start {}: {err:#}", req.harness.label());
            log::error!("{message}");
            // The run was dropped: nobody is left to tell.
            let _ = errors.send(AgentEvent::Error(message));
            let _ = errors.send(AgentEvent::Done(DoneStatus::Failed));
        }
    };
    let runtime = runtime::runtime();
    if let Some(ready) = ready {
        runtime.spawn(async move {
            let _ = ready.await;
            tokio::task::spawn_blocking(start_turn);
        });
    } else {
        runtime.spawn_blocking(start_turn);
    }
    (handle, events)
}

fn launch_for(req: &SpawnRequest) -> (process::Launch, HarnessProcessHandle, EventRx) {
    process::Launch::new(
        permission_responder(req.harness),
        can_steer(req.harness, req.compact),
    )
}

/// Finds `req.harness`'s CLI and starts it. May block.
fn start(req: &SpawnRequest, launch: process::Launch) -> Result<()> {
    if !std::path::Path::new(&req.cwd).is_dir() {
        bail!("working directory does not exist: {}", req.cwd);
    }
    match req.harness {
        HarnessKind::Claude => claude::spawn(req, launch),
        HarnessKind::Antigravity => antigravity::spawn(req, launch),
        HarnessKind::Codex => codex::spawn(req, launch),
        HarnessKind::Grok => grok::spawn(req, launch),
        HarnessKind::OpenCode => opencode::spawn(req, launch),
    }
}

/// How BenCode answers `harness`'s permission prompts on its stdin, if it
/// asks them there.
fn permission_responder(harness: HarnessKind) -> Option<handle::PermissionResponder> {
    match harness {
        HarnessKind::Claude => Some(claude::permission_response),
        HarnessKind::Grok | HarnessKind::Antigravity => Some(acp::permission_response),
        HarnessKind::Codex => Some(codex::permission_response),
        HarnessKind::OpenCode => None,
    }
}

/// Whether `harness` answers permission prompts through BenCode (its
/// handle has a responder): a remote turn's handle says the same.
pub fn answers_permissions(harness: HarnessKind) -> bool {
    permission_responder(harness).is_some()
}

/// Whether a turn of `harness` takes follow-ups while it runs
/// (`ProcessSpec.can_steer`); a compaction is not a turn to add to.
pub fn can_steer(harness: HarnessKind, compact: bool) -> bool {
    match harness {
        HarnessKind::Claude => true,
        HarnessKind::Grok | HarnessKind::Codex => !compact,
        HarnessKind::Antigravity | HarnessKind::OpenCode => false,
    }
}

pub(crate) fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Every file or directory path parameter name any supported harness sends,
/// shared by ACP/Antigravity input normalization, edit tracking, and tool
/// summaries. File-path keys come first (`..TOOL_FILE_PATH_COUNT`), followed
/// by directory/search keys used by non-edit tools.
pub(crate) const TOOL_PATH_KEYS: &[&str] = &[
    "file_path",
    "filePath",
    "path",
    "Path",
    "notebook_path",
    "TargetFile",
    "target_file",
    "AbsolutePath",
    "absolute_path",
    "File",
    "target_directory",
    "directory",
    "DirectoryPath",
    "SearchPath",
];
const TOOL_FILE_PATH_COUNT: usize = 10;

/// The distinct, non-empty file paths a tool input names: single-file keys
/// (`file_path`, `path`, `Path`, `filePath`, `TargetFile`, …) and Codex's
/// `changes` list or map.
pub fn tool_file_paths(input: &Value) -> Vec<String> {
    let (file_keys, _) = TOOL_PATH_KEYS.split_at(TOOL_FILE_PATH_COUNT);
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            paths.push(trimmed.to_string());
        }
    };
    for key in file_keys {
        if let Some(path) = str_field(input, key) {
            push(path);
        }
    }
    match input.get("changes") {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(path) = str_field(item, "path") {
                    push(path);
                }
                if let Some(path) = str_field(item, "movePath") {
                    push(path);
                }
            }
        }
        Some(Value::Object(map)) => {
            for path in map.keys() {
                push(path);
            }
        }
        _ => {}
    }
    paths
}

/// Formats one or more file paths as `first` or `first (+N)`.
pub fn format_path_summary(first: &str, total: usize) -> String {
    if total > 1 {
        format!("{first} (+{})", total - 1)
    } else {
        first.to_string()
    }
}

/// `summary` behind the local files a call uploads ([`ATTACHMENT_PATHS`]),
/// each named whole. An approval is this one line: what would leave the
/// machine must be on it, whatever else is cut short.
pub(crate) fn with_attached_files(summary: String, input: &Value) -> String {
    let paths = attached_files(input);
    if paths.is_empty() {
        return summary;
    }
    format!("Attach {}: {summary}", paths.join(", "))
}

/// The paths under [`ATTACHMENT_PATHS`], at any depth: an agent may wrap an
/// MCP tool's arguments in its own, as JSON or as the text of it
/// (Antigravity's `call_mcp_tool` has been seen with both).
pub(crate) fn attached_files(input: &Value) -> Vec<String> {
    fn collect(value: &Value, paths: &mut Vec<String>) {
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    match value {
                        Value::Array(items) if key == ATTACHMENT_PATHS => {
                            paths.extend(items.iter().filter_map(Value::as_str).map(String::from));
                        }
                        Value::String(path) if key == ATTACHMENT_PATHS => paths.push(path.clone()),
                        nested => collect(nested, paths),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| collect(item, paths)),
            Value::String(text) if text.contains(ATTACHMENT_PATHS) => {
                if let Ok(nested) = serde_json::from_str::<Value>(text) {
                    collect(&nested, paths);
                }
            }
            _ => {}
        }
    }
    let mut paths = Vec::new();
    collect(input, &mut paths);
    paths
}

/// One-line, human-readable summary of a tool call for transcripts and approval
/// prompts. File paths are kept whole so clicking a transcript chip can open
/// them even when a worktree path is longer than [`SUMMARY_MAX_CHARS`].
pub fn summarize_tool_input(tool: &str, input: &Value) -> String {
    with_attached_files(input_line(tool, input), input)
}

fn input_line(tool: &str, input: &Value) -> String {
    if let Some(command) = str_field(input, "command") {
        return truncate_chars(command, SUMMARY_MAX_CHARS);
    }
    let file_paths = tool_file_paths(input);
    if let Some(first) = file_paths.first() {
        return format_path_summary(first, file_paths.len());
    }
    let (_, dir_keys) = TOOL_PATH_KEYS.split_at(TOOL_FILE_PATH_COUNT);
    if let Some(dir) = dir_keys
        .iter()
        .find_map(|key| str_field(input, key))
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        return dir.to_string();
    }
    let preferred = ["pattern", "url", "query", "description"];
    let summary = preferred
        .iter()
        .find_map(|key| str_field(input, key))
        .map(String::from)
        .unwrap_or_else(|| match input {
            Value::Null => tool.to_string(),
            other => other.to_string(),
        });
    truncate_chars(&summary, SUMMARY_MAX_CHARS)
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_launch_error_in_the_background_ends_the_turn() {
        let req = SpawnRequest {
            harness: HarnessKind::Claude,
            cwd: "/nonexistent/bencode-test".into(),
            prompt: "hi".into(),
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
        };
        let (ready, baseline) = oneshot::channel();
        let (handle, mut events) = spawn_in_background_after(req, Some(baseline));
        assert!(handle.can_steer());
        let got: Vec<AgentEvent> = runtime::runtime().block_on(async {
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(50), events.recv())
                    .await
                    .is_err(),
                "the harness started before its baseline was ready"
            );
            ready.send(()).unwrap();
            let mut got = Vec::new();
            while let Some(event) = events.recv().await {
                got.push(event);
            }
            got
        });
        assert!(
            matches!(&got[..], [AgentEvent::Error(message), AgentEvent::Done(DoneStatus::Failed)]
            if message.starts_with("Failed to start Claude Code: working directory does not exist"))
        );
    }

    #[test]
    fn harness_ids_round_trip() {
        for kind in ALL_HARNESSES {
            assert_eq!(HarnessKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(
            HarnessKind::from_id("pi"),
            None,
            "unsupported harnesses must not silently become Claude"
        );
    }

    #[test]
    fn summary_prefers_meaningful_fields_and_truncates_on_char_boundary() {
        assert_eq!(
            summarize_tool_input("Bash", &json!({"command": "ls -la"})),
            "ls -la"
        );
        assert_eq!(
            summarize_tool_input("Edit", &json!({"file_path": "/a.rs", "old": "x"})),
            "/a.rs"
        );
        let long = "é".repeat(SUMMARY_MAX_CHARS + 10);
        let summary = summarize_tool_input("Bash", &json!({ "command": long }));
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS + 1);

        // Long file paths stay untruncated so transcript chips stay clickable.
        let long_path = format!("/Users/dev/{}/index.md", "segment/".repeat(25));
        assert!(long_path.len() > SUMMARY_MAX_CHARS);
        assert_eq!(
            summarize_tool_input("Read", &json!({ "file_path": long_path })),
            long_path
        );
        assert_eq!(
            summarize_tool_input("Read", &json!({ "filePath": "/repo/a.rs" })),
            "/repo/a.rs"
        );
        assert_eq!(
            summarize_tool_input("NotebookEdit", &json!({ "notebook_path": "/repo/n.ipynb" })),
            "/repo/n.ipynb"
        );
        assert_eq!(
            summarize_tool_input(
                "Edit",
                &json!({ "changes": [{ "path": "/repo/a.rs", "kind": "update" }] })
            ),
            "/repo/a.rs"
        );
        assert_eq!(
            summarize_tool_input(
                "Edit",
                &json!({ "changes": [{ "path": "/repo/a.rs" }, { "path": "/repo/b.rs" }] })
            ),
            "/repo/a.rs (+1)"
        );
    }

    #[test]
    fn files_a_call_uploads_are_named_whole_ahead_of_the_rest() {
        let long_path = format!("/Users/dev/{}/demo.mp4", "segment/".repeat(25));
        // The description alone used to stand for the whole call.
        assert_eq!(
            summarize_tool_input(
                "mcp__bencode-backlog__backlog_create_issue",
                &json!({
                    "description": "It fails.",
                    "attachmentPaths": ["/tmp/shot.png", long_path],
                })
            ),
            format!("Attach /tmp/shot.png, {long_path}: It fails.")
        );
        // Wrapped arguments, or a lone path where a list is asked for.
        for arguments in [
            json!({ "attachmentPaths": "/tmp/shot.png" }),
            json!(r#"{"key":"PROJ-1","attachmentPaths":["/tmp/shot.png"]}"#),
            json!([{ "attachmentPaths": ["/tmp/shot.png"] }]),
        ] {
            assert_eq!(
                summarize_tool_input("tool", &json!({ "query": "x", "Arguments": arguments })),
                "Attach /tmp/shot.png: x"
            );
        }
        // Text that only mentions the name is text.
        assert_eq!(
            summarize_tool_input("Grep", &json!({ "pattern": "attachmentPaths" })),
            "attachmentPaths"
        );
        assert_eq!(
            summarize_tool_input("tool", &json!({ "query": "x", "attachmentPaths": [] })),
            "x"
        );
    }

    #[test]
    fn spawn_rejects_missing_cwd() {
        let req = SpawnRequest {
            harness: HarnessKind::Claude,
            cwd: "/definitely/not/here".into(),
            prompt: "hi".into(),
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
        };
        assert!(spawn(&req).is_err());
    }
}
