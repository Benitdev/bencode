//! OpenCode via `opencode run --format json`, which prints one JSON event per
//! line (`text`, `reasoning`, `tool_use`, `step_finish`, `error`). MonoCode
//! drives `opencode serve` over HTTP instead; the one-shot CLI keeps this
//! port dependency-free at the cost of interactive approvals.
//!
//! OpenCode 2 (`@opencode/cli`) prints the same events but takes other
//! flags: the variant goes in the model (`provider/model#variant`), and
//! `run` talks to a shared background server unless given `--standalone`.
//! A turn runs standalone, so the server sees this turn's environment (the
//! browser's inline config, `bencode app`) and dies with it on Stop.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use anyhow::Result;
use serde_json::Value;

use crate::harness::events::{AgentEvent, TurnMetrics};
use crate::harness::process::{Launch, LineParser, ProcessSpec, StdinMode};
use crate::harness::resolver::HarnessResolver;
use crate::harness::{PermissionPolicy, SpawnRequest, str_field};

pub(super) fn spawn(req: &SpawnRequest, launch: Launch) -> Result<()> {
    let program = HarnessResolver::resolve_opencode().unwrap_or_else(|| "opencode".into());
    let v2 = is_v2(&program);
    let args = if v2 {
        build_args_v2(req)
    } else {
        build_args(req)
    };
    let spec = ProcessSpec {
        program,
        args,
        cwd: req.cwd.clone(),
        stdin: StdinMode::Null,
        account: None,
        // OpenCode 2's `run` takes its project from `$PWD`, not the
        // process' folder: BenCode's own would put the turn in the wrong one.
        env: [("PWD".to_string(), req.cwd.clone())]
            .into_iter()
            .chain(inline_config(req, v2))
            .chain(super::app_env_with_computer(req))
            .collect(),
    };
    launch.spawn(spec, OpenCodeParser::default())
}

/// The MCP servers BenCode offers as OpenCode's inline config, which it
/// merges over the user's own.
fn inline_config(req: &SpawnRequest, v2: bool) -> Option<(String, String)> {
    if req.mcp_servers.is_empty() {
        return None;
    }
    let servers: serde_json::Map<String, serde_json::Value> = (req.mcp_servers.iter())
        .map(|launch| {
            let command: Vec<&str> = std::iter::once(launch.command.as_str())
                .chain(launch.args.iter().map(String::as_str))
                .collect();
            let mut server = serde_json::json!({ "type": "local", "command": command });
            if !v2 {
                server["enabled"] = Value::Bool(true);
            }
            if launch.name == crate::mcp::COMPUTER_SERVER {
                let name = crate::mcp::COMPUTER_TURN_ENV;
                server["environment"] = serde_json::json!({ (name): format!("{{env:{name}}}") });
                // The first desktop call can wait for a person to approve.
                server["timeout"] = serde_json::json!(90_000);
                if v2 {
                    // Expose screenshot image content directly to the model.
                    server["codemode"] = Value::Bool(false);
                }
            } else if launch.name == crate::mcp::BROWSER_SERVER {
                let name = crate::mcp::BROWSER_TURN_ENV;
                server["environment"] = serde_json::json!({ (name): format!("{{env:{name}}}") });
            } else if launch.name == crate::mcp::BACKLOG_SERVER && !v2 {
                // A minute by default; OpenCode 2 waits for hours.
                let millis = crate::mcp::BACKLOG_TOOL_TIMEOUT.as_secs() * 1_000;
                server["timeout"] = serde_json::json!(millis);
            }
            (launch.name.clone(), server)
        })
        .collect();
    let config = if v2 {
        serde_json::json!({ "mcp": { "servers": servers } })
    } else {
        serde_json::json!({ "mcp": servers })
    };
    Some(("OPENCODE_CONFIG_CONTENT".into(), config.to_string()))
}

fn build_args(req: &SpawnRequest) -> Vec<String> {
    let mut args: Vec<String> = vec!["run".into(), "--format".into(), "json".into()];
    if let Some(model) = &req.model {
        args.extend(["--model".into(), model.clone()]);
    }
    // MonoCode sends these with each prompt; `opencode run` takes them as flags.
    for (id, flag) in [("variant", "--variant"), ("agent", "--agent")] {
        if let Some(value) = req.settings.get(id) {
            args.extend([flag.into(), value.clone()]);
        }
    }
    if let Some(session) = &req.resume_id {
        args.extend(["--session".into(), session.clone()]);
    }
    let prompt = crate::harness::attachments::plain_prompt(&req.prompt, &req.attachments);
    args.extend(["--".into(), prompt]);
    args
}

fn build_args_v2(req: &SpawnRequest) -> Vec<String> {
    let mut args: Vec<String> = ["run", "--standalone", "--format", "json"]
        .map(String::from)
        .into();
    if let Some(model) = &req.model {
        let model = match req.settings.get("variant") {
            Some(variant) => format!("{model}#{variant}"),
            None => model.clone(),
        };
        args.extend(["--model".into(), model]);
    }
    if let Some(agent) = req.settings.get("agent") {
        args.extend(["--agent".into(), agent.clone()]);
    }
    if let Some(session) = &req.resume_id {
        args.extend(["--session".into(), session.clone()]);
    }
    if req.permission == PermissionPolicy::AutoApprove {
        args.push("--auto".into());
    }
    let prompt = crate::harness::attachments::plain_prompt(&req.prompt, &req.attachments);
    args.extend(["--".into(), prompt]);
    args
}

/// Whether the OpenCode at `program` is 2 or later. Asking it takes a
/// process, so the answer is kept until the file changes (an update). The
/// model catalog asks at launch; a turn asks off the UI thread
/// (`harness::spawn_in_background`).
pub fn is_v2(program: &Path) -> bool {
    static SEEN: Mutex<Option<(PathBuf, Option<SystemTime>, bool)>> = Mutex::new(None);
    let modified = std::fs::metadata(program).and_then(|m| m.modified()).ok();
    let mut seen = SEEN.lock().unwrap_or_else(|err| err.into_inner());
    if let Some((path, at, v2)) = seen.as_ref()
        && path == program
        && *at == modified
    {
        return *v2;
    }
    let v2 = crate::harness::resolver::cli_version(program)
        .and_then(|version| version.first().copied())
        .is_some_and(|major| major >= 2);
    *seen = Some((program.to_path_buf(), modified, v2));
    v2
}

#[derive(Default)]
pub struct OpenCodeParser {
    session_announced: bool,
}

impl LineParser for OpenCodeParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(rec) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        if !self.session_announced
            && let Some(id) = str_field(&rec, "sessionID")
        {
            self.session_announced = true;
            events.push(AgentEvent::SessionStarted {
                provider_session_id: id.to_string(),
                started_over: false,
            });
        }

        let part = rec.get("part").unwrap_or(&Value::Null);
        match str_field(&rec, "type") {
            Some("text") => {
                if let Some(text) = str_field(part, "text").filter(|t| !t.is_empty()) {
                    events.push(AgentEvent::TextDelta(text.to_string()));
                }
            }
            Some("reasoning") => {
                if let Some(text) = str_field(part, "text").filter(|t| !t.is_empty()) {
                    events.push(AgentEvent::ThinkingDelta(text.to_string()));
                }
            }
            Some("tool_use") => on_tool_use(part, &mut events),
            Some("step_finish") => {
                if let Some(tokens) = part.get("tokens") {
                    let field = |name: &str| tokens.get(name).and_then(Value::as_u64).unwrap_or(0);
                    let input_tokens = field("input");
                    let output_tokens = field("output") + field("reasoning");
                    events.push(AgentEvent::Usage {
                        input_tokens,
                        output_tokens,
                        total_tokens: input_tokens + output_tokens,
                        context_window: None,
                    });
                    // MonoCode `turnMetricsFromMessageInfo`.
                    let cache = tokens.get("cache");
                    let cached = |name: &str| {
                        cache
                            .and_then(|c| c.get(name))
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                    };
                    let (read, write) = (cached("read"), cached("write"));
                    if let Some(metrics) = TurnMetrics::from_counts(
                        input_tokens,
                        output_tokens,
                        read,
                        write,
                        cache.is_some().then_some(input_tokens + read + write),
                    ) {
                        events.push(AgentEvent::TurnMetrics(metrics));
                    }
                }
            }
            Some("error") => {
                let error = rec.get("error").unwrap_or(&Value::Null);
                let message = error
                    .pointer("/data/message")
                    .and_then(Value::as_str)
                    .or_else(|| str_field(error, "message"))
                    .or_else(|| str_field(error, "name"))
                    .unwrap_or("OpenCode error");
                events.push(AgentEvent::Error(message.to_string()));
            }
            _ => {}
        }
        events
    }
}

fn on_tool_use(part: &Value, events: &mut Vec<AgentEvent>) {
    let Some(id) = str_field(part, "callID").or_else(|| str_field(part, "id")) else {
        return;
    };
    let state = part.get("state").unwrap_or(&Value::Null);
    events.push(AgentEvent::ToolCallStart {
        id: id.to_string(),
        name: str_field(part, "tool").unwrap_or("tool").to_string(),
        input: state.get("input").cloned().unwrap_or(Value::Null),
    });
    let status = str_field(state, "status");
    if matches!(status, Some("completed" | "error")) {
        let output = str_field(state, "output")
            .or_else(|| str_field(state, "error"))
            .unwrap_or_default();
        events.push(AgentEvent::ToolCallFinish {
            id: id.to_string(),
            output: output.to_string(),
            success: status == Some("completed"),
            patch: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn app_tools_follow_the_opencode_versions_config_shape() {
        let mut req = SpawnRequest {
            harness: crate::harness::HarnessKind::OpenCode,
            cwd: "/tmp".into(),
            prompt: "go".into(),
            model: None,
            permission: crate::harness::PermissionPolicy::Ask,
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
        assert!(inline_config(&req, false).is_none());
        req.mcp_servers = vec![crate::mcp::McpLaunch {
            name: "bencode-browser".into(),
            command: "/bin/bencode".into(),
            args: vec!["--browser-mcp".into(), "/tmp/b.sock".into()],
        }];
        let (key, value) = inline_config(&req, false).unwrap();
        assert_eq!(key, "OPENCODE_CONFIG_CONTENT");
        let config: serde_json::Value = serde_json::from_str(&value).unwrap();
        assert_eq!(
            config["mcp"]["bencode-browser"],
            json!({
                "type": "local",
                "command": ["/bin/bencode", "--browser-mcp", "/tmp/b.sock"],
                "enabled": true,
                "environment": { "BENCODE_BROWSER_TURN": "{env:BENCODE_BROWSER_TURN}" }
            })
        );
        req.mcp_servers.push(crate::mcp::McpLaunch {
            name: crate::mcp::COMPUTER_SERVER.into(),
            command: "/bin/bencode".into(),
            args: vec!["--computer-use-mcp".into(), "/tmp/b.sock".into()],
        });
        let (_, value) = inline_config(&req, true).unwrap();
        let config: Value = serde_json::from_str(&value).unwrap();
        assert_eq!(config["mcp"]["servers"]["bencode-browser"]["type"], "local");
        assert_eq!(
            config["mcp"]["servers"]["bencode-computer"],
            json!({
                "type": "local",
                "command": ["/bin/bencode", "--computer-use-mcp", "/tmp/b.sock"],
                "codemode": false,
                "timeout": 90_000,
                "environment": { "BENCODE_COMPUTER_TURN": "{env:BENCODE_COMPUTER_TURN}" }
            })
        );
        // OpenCode 1 gives up on a call after a minute, while a video uploads.
        req.mcp_servers = vec![crate::mcp::McpLaunch {
            name: crate::mcp::BACKLOG_SERVER.into(),
            command: "/bin/bencode".into(),
            args: vec!["--backlog-mcp".into()],
        }];
        let timeout = |v2, at: &str| -> Value {
            let (_, value) = inline_config(&req, v2).unwrap();
            let config: Value = serde_json::from_str(&value).unwrap();
            config.pointer(at).unwrap()["timeout"].clone()
        };
        assert_eq!(timeout(false, "/mcp/bencode-backlog"), 600_000);
        assert!(timeout(true, "/mcp/servers/bencode-backlog").is_null());
    }

    #[test]
    fn opencode_2_takes_the_variant_in_the_model() {
        let mut req = SpawnRequest {
            harness: crate::harness::HarnessKind::OpenCode,
            cwd: "/tmp".into(),
            prompt: "go".into(),
            model: Some("opencode/glm-5.3-flash-free".into()),
            permission: PermissionPolicy::AutoApprove,
            resume_id: Some("ses_1".into()),
            disable_hooks: false,
            attachments: Vec::new(),
            plan: false,
            compact: false,
            settings: [("variant".to_string(), "low".to_string())]
                .into_iter()
                .collect(),
            account: None,
            computer_turn: None,
            browser_turn: None,
            mcp_servers: Vec::new(),
            app: None,
            system_prompt: None,
            fresh_prompt: None,
        };
        assert_eq!(
            build_args_v2(&req),
            [
                "run",
                "--standalone",
                "--format",
                "json",
                "--model",
                "opencode/glm-5.3-flash-free#low",
                "--session",
                "ses_1",
                "--auto",
                "--",
                "go",
            ]
        );
        req.permission = PermissionPolicy::Ask;
        assert!(!build_args_v2(&req).contains(&"--auto".to_string()));
    }

    #[test]
    fn parses_opencode_2_tool_calls() {
        // `opencode run --format json`, OpenCode 2.0.32 (trimmed).
        let line = r#"{"type":"tool_use","timestamp":1,"sessionID":"ses_2","part":{"partID":"prt_1","sessionID":"ses_2","messageID":"msg_1","type":"tool","id":"call_1","tool":"shell","state":{"status":"completed","input":{"command":"touch made.txt"},"output":"(no output)","title":"shell"}}}"#;
        let events = OpenCodeParser::default().parse_line(line);
        assert_eq!(
            events[1..],
            [
                AgentEvent::ToolCallStart {
                    id: "call_1".into(),
                    name: "shell".into(),
                    input: json!({"command": "touch made.txt"})
                },
                AgentEvent::ToolCallFinish {
                    id: "call_1".into(),
                    output: "(no output)".into(),
                    success: true,
                    patch: None,
                },
            ]
        );
    }

    #[test]
    fn parses_run_json_events() {
        let mut parser = OpenCodeParser::default();
        let events: Vec<_> = [
            r#"{"type":"step_start","sessionID":"ses_1","part":{}}"#,
            r#"{"type":"text","sessionID":"ses_1","part":{"type":"text","text":"Hi"}}"#,
            r#"{"type":"tool_use","sessionID":"ses_1","part":{"callID":"c1","tool":"bash","state":{"status":"completed","input":{"command":"ls"},"output":"x"}}}"#,
            r#"{"type":"step_finish","sessionID":"ses_1","part":{"tokens":{"input":4,"output":2,"reasoning":1}}}"#,
        ]
        .iter()
        .flat_map(|line| parser.parse_line(line))
        .collect();

        assert_eq!(
            events,
            vec![
                AgentEvent::SessionStarted {
                    provider_session_id: "ses_1".into(),
                    started_over: false
                },
                AgentEvent::TextDelta("Hi".into()),
                AgentEvent::ToolCallStart {
                    id: "c1".into(),
                    name: "bash".into(),
                    input: json!({"command": "ls"})
                },
                AgentEvent::ToolCallFinish {
                    id: "c1".into(),
                    output: "x".into(),
                    success: true,
                    patch: None,
                },
                AgentEvent::Usage {
                    input_tokens: 4,
                    output_tokens: 3,
                    total_tokens: 7,
                    context_window: None,
                },
                AgentEvent::TurnMetrics(TurnMetrics {
                    input_tokens: Some(4),
                    output_tokens: Some(3),
                    ..Default::default()
                }),
            ]
        );
    }
}
