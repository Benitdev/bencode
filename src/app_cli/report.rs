//! The CLI's side of a worker's `report.ask` and `report.wait`
//! (`bots/coordination.rs`): the app answers one call within the socket's
//! time, so the CLI keeps calling `report.wait` until the question is
//! answered or the call's `timeoutMs` runs out, then prints one answer.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::bots::coordination::{WAIT_SLICE_MS, wait_budget_ms};

/// Whether `action` waits for an answer.
pub fn waits(action: &str) -> bool {
    matches!(action, "report.ask" | "report.wait")
}

/// What to do with a call's result, `left` before the wait ends.
#[derive(Debug, PartialEq)]
enum Step {
    /// Print it: answered, or not a question's status.
    Done(Value),
    /// Wait again on this question, for at most this long.
    Wait(String, Duration),
    /// The wait is over unanswered.
    TimedOut(Value),
}

fn step(result: Value, left: Duration) -> Step {
    let pending = result.get("status").and_then(Value::as_str) == Some("pending");
    let ask = result
        .get("askId")
        .and_then(Value::as_str)
        .map(str::to_string);
    match ask {
        Some(ask) if pending && left >= Duration::from_secs(1) => {
            Step::Wait(ask, left.min(Duration::from_millis(WAIT_SLICE_MS)))
        }
        Some(ask) if pending => Step::TimedOut(json!({
            "askId": ask,
            "status": "timeout",
            "hint": format!(
                "Not answered yet. Call report.wait {{\"askId\":\"{ask}\"}} to wait again, or end \
                 your turn: the answer then arrives as your next message."
            ),
        })),
        _ => Step::Done(result),
    }
}

/// `action` sent, then `report.wait` until answered or out of time; the
/// last reply, as `server::call` gives it.
pub fn call_waiting(
    socket: &Path,
    token: &str,
    action: &str,
    input: Value,
    request_id: &str,
) -> Result<Value, (String, bool)> {
    let deadline = Instant::now() + Duration::from_millis(wait_budget_ms(&input));
    let mut line =
        json!({ "token": token, "action": action, "input": input, "requestId": request_id });
    loop {
        let reply = super::server::call(socket, &line)?;
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            return Ok(reply);
        }
        let result = reply.get("result").cloned().unwrap_or(Value::Null);
        let left = deadline.saturating_duration_since(Instant::now());
        match step(result, left) {
            Step::Done(result) | Step::TimedOut(result) => {
                return Ok(json!({ "ok": true, "result": result }));
            }
            Step::Wait(ask, slice) => {
                line = json!({
                    "token": token,
                    "action": "report.wait",
                    "input": { "askId": ask, "timeoutMs": slice.as_millis().max(1_000) as u64 },
                    "requestId": super::random_hex(16),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_question_is_waited_on_until_time_runs_out() {
        let pending = json!({ "askId": "ask-1", "status": "pending" });
        assert_eq!(
            step(pending.clone(), Duration::from_secs(90)),
            Step::Wait("ask-1".into(), Duration::from_millis(WAIT_SLICE_MS))
        );
        assert_eq!(
            step(pending.clone(), Duration::from_secs(3)),
            Step::Wait("ask-1".into(), Duration::from_secs(3))
        );
        let Step::TimedOut(out) = step(pending, Duration::ZERO) else {
            panic!("timed out");
        };
        assert_eq!(out["status"], "timeout");
        assert!(out["hint"].as_str().unwrap().contains("report.wait"));

        let answered = json!({ "askId": "ask-1", "status": "answered", "answer": "pg" });
        assert_eq!(
            step(answered.clone(), Duration::from_secs(9)),
            Step::Done(answered)
        );
        assert!(waits("report.ask") && waits("report.wait") && !waits("report.done"));
    }
}
