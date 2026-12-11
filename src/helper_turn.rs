//! One tool-less turn on any harness's model (`harness:model`), for the
//! text BenCode writes on the user's own sign-in: Inbox translations,
//! commit messages and pull request text. Claude answers through the
//! isolated `claude -p` (`git::text::run_claude_on`); another harness
//! through `harness::spawn`, its text gathered until the turn ends.
//!
//! Runs a process and blocks; use the background executor.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::git::text::run_claude_on;
use crate::harness::events::{AgentEvent, DoneStatus};
use crate::harness::{self, EventRx, HarnessKind, PermissionPolicy, SpawnRequest, catalog};

/// How often a running turn looks at its cancel flag.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// One turn of `model` (`harness:model`) on `prompt`: its text. Claude runs
/// in `claude_cwd`; another harness in a neutral folder, so no project's
/// instructions or files go along (the prompt carries what it needs).
pub fn ask(
    model: &str,
    claude_cwd: &str,
    prompt: &str,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let kind = (model.split_once(':'))
        .and_then(|(id, _)| HarnessKind::from_id(id))
        .ok_or_else(|| format!("BenCode cannot write text with `{model}`."))?;
    let cli_model = catalog::cli_model_id(model);
    if kind == HarnessKind::Claude {
        let model = cli_model.as_deref().unwrap_or("haiku");
        return run_claude_on(model, claude_cwd, prompt, timeout, cancel);
    }
    let request = SpawnRequest {
        harness: kind,
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        prompt: prompt.to_string(),
        model: cli_model,
        // The harness's sandboxed default; a tool it asks for is refused.
        permission: PermissionPolicy::Ask,
        resume_id: None,
        disable_hooks: true,
        attachments: Vec::new(),
        plan: false,
        compact: false,
        settings: catalog::resolved_settings(model, None),
        account: None,
        computer_turn: None,
        browser_turn: None,
        mcp_servers: Vec::new(),
        app: None,
        system_prompt: None,
        fresh_prompt: None,
    };
    let label = kind.label();
    let (handle, mut events) =
        harness::spawn(&request).map_err(|err| format!("Could not start {label}: {err:#}"))?;
    let reply = harness::runtime::runtime().block_on(async {
        tokio::select! {
            reply = tokio::time::timeout(timeout, gather(&mut events)) => {
                reply.unwrap_or_else(|_| Err(format!("{label} took too long to answer.")))
            }
            () = cancelled(cancel) => Err("Cancelled".into()),
        }
    });
    if reply.is_err() {
        handle.cancel();
    }
    reply
}

async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

/// A turn's text, until it ends.
async fn gather(events: &mut EventRx) -> Result<String, String> {
    let mut text = String::new();
    let mut error = None;
    let mut completed = false;
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::TextDelta(delta) => text.push_str(&delta),
            AgentEvent::PermissionRequest(_) => {
                return Err("The model asked to use a tool; this needs none.".into());
            }
            AgentEvent::UsageLimited { .. } => {
                return Err("The model's usage limit is reached; pick another in Settings.".into());
            }
            AgentEvent::Error(err) => error = Some(err),
            AgentEvent::Done(DoneStatus::Completed) => {
                completed = true;
                break;
            }
            // Text cut off by a failure is not an answer: a half-written
            // commit message would be taken for a whole one.
            AgentEvent::Done(_) => {
                return Err(error.unwrap_or_else(|| "The model stopped before answering.".into()));
            }
            _ => {}
        }
    }
    if !completed {
        return Err(error.unwrap_or_else(|| "The model stopped before answering.".into()));
    }
    match error {
        Some(err) if text.trim().is_empty() => Err(err),
        _ => Ok(text),
    }
}

/// "Model replied: …" for an answer that would not parse, or a note that
/// it was empty.
pub fn unreadable(what: &str, output: &str) -> String {
    let snippet: String = output.split_whitespace().collect::<Vec<_>>().join(" ");
    let snippet: String = snippet.chars().take(240).collect();
    if snippet.is_empty() {
        format!("Could not {what}. The model returned no text.")
    } else {
        format!("Could not {what}. Model replied: {snippet}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gathered(events: Vec<AgentEvent>) -> Result<String, String> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        for event in events {
            tx.send(event).unwrap();
        }
        drop(tx);
        crate::harness::runtime::runtime().block_on(gather(&mut rx))
    }

    #[test]
    fn another_harness_s_text_is_gathered_until_done() {
        let reply = gathered(vec![
            AgentEvent::TextDelta("{\"body\": ".into()),
            AgentEvent::TextDelta("\"Xong.\"}".into()),
            AgentEvent::Done(DoneStatus::Completed),
            AgentEvent::TextDelta("after".into()),
        ]);
        assert_eq!(reply.as_deref(), Ok("{\"body\": \"Xong.\"}"));
    }

    #[test]
    fn a_failed_turn_without_text_says_why() {
        let reply = gathered(vec![
            AgentEvent::Error("not signed in".into()),
            AgentEvent::Done(DoneStatus::Failed),
        ]);
        assert_eq!(reply, Err("not signed in".into()));
    }

    #[test]
    fn text_cut_off_by_a_failure_is_not_an_answer() {
        let reply = gathered(vec![
            AgentEvent::TextDelta("{\"subject\": \"Add".into()),
            AgentEvent::Done(DoneStatus::Failed),
        ]);
        assert!(reply.is_err());
    }

    #[test]
    fn a_closed_stream_without_done_is_not_an_answer() {
        let reply = gathered(vec![
            AgentEvent::TextDelta("{\"subject\": \"Add".into()),
            AgentEvent::Error("process exited".into()),
        ]);
        assert_eq!(reply, Err("process exited".into()));

        let silent = gathered(vec![AgentEvent::TextDelta("{\"subject\": \"Add".into())]);
        assert!(silent.is_err());
    }

    #[test]
    fn a_tool_request_ends_the_turn() {
        let request = crate::harness::events::PermissionRequest {
            request_id: "1".into(),
            tool: "Bash".into(),
            description: String::new(),
            input: serde_json::Value::Null,
        };
        let reply = gathered(vec![
            AgentEvent::PermissionRequest(request),
            AgentEvent::TextDelta("late".into()),
        ]);
        assert!(reply.is_err());
    }

    #[test]
    fn an_unknown_harness_is_refused_before_any_process() {
        let err = ask(
            "nope:model",
            "/",
            "hi",
            Duration::from_secs(1),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(err.contains("nope:model"), "{err}");
    }

    #[test]
    fn unreadable_replies_quote_the_model() {
        assert_eq!(
            unreadable("translate", "  "),
            "Could not translate. The model returned no text."
        );
        assert_eq!(
            unreadable("translate", "not\n json"),
            "Could not translate. Model replied: not json"
        );
    }
}
