//! Antigravity's 5-hour and weekly usage (BenCode's own; MonoCode reads
//! none), as `agy usage --output-format json` reports it (`agy` 1.5.22 and
//! later). `agy` asks its own API with its own sign-in; BenCode reads no
//! token and calls nothing itself. Models share limits in groups (Gemini;
//! Claude and GPT), so a snapshot is one group's.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{
    Fetched, ProviderRateLimits, RateLimitWindow, SESSION_WINDOW_MINUTES, WEEKLY_WINDOW_MINUTES,
    clamp_used_percent, number_field, ok_limits, parse_reset_timestamp,
};
use crate::harness::antigravity::reports_usage;
use crate::harness::probe::run_capturing;
use crate::harness::resolver::HarnessResolver;

const CLI_TIMEOUT: Duration = Duration::from_secs(20);

/// One reply holds every group, and the groups are read together (the
/// popover, a turn's end): a read this recent answers the other group too.
/// Short, so a read after a turn never gets the reply from before it.
const REPLY_FRESH: Duration = Duration::from_secs(2);

/// The last `agy usage` reply and the generation it was asked in. Held
/// across the run, so a second group's read waits for the first instead of
/// starting another `agy`.
static LAST_REPLY: Mutex<Option<(Instant, u64, Reply)>> = Mutex::new(None);

/// Moves on when what `agy` would report has changed (a turn, another
/// account): a reply asked before it is not reused.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The next read asks `agy` again. Never waits for a read in flight.
pub fn forget_reply() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone)]
enum Reply {
    Usage(Value),
    Unavailable(String),
    Failed(String),
}

/// The limit groups, as the usage key's account id.
pub const GEMINI_GROUP: &str = "gemini";
pub const THIRD_PARTY_GROUP: &str = "3p";
pub const GROUPS: [&str; 2] = [GEMINI_GROUP, THIRD_PARTY_GROUP];

/// The group whose limits `model` (`antigravity:claude-sonnet-4-6`) draws on.
pub fn group_of(model: &str) -> &'static str {
    let model = model.to_ascii_lowercase();
    if model.contains("claude") || model.contains("gpt") {
        THIRD_PARTY_GROUP
    } else {
        GEMINI_GROUP
    }
}

/// What the details popover calls a group.
pub fn group_title(group: &str) -> &'static str {
    if group == THIRD_PARTY_GROUP {
        "Claude and GPT models"
    } else {
        "Gemini models"
    }
}

pub fn fetch(group: &str, now: i64) -> Fetched {
    let reply = {
        let mut last = LAST_REPLY.lock().unwrap_or_else(|err| err.into_inner());
        let generation = GENERATION.load(Ordering::Relaxed);
        match last.as_ref() {
            Some((at, asked, reply)) if *asked == generation && at.elapsed() < REPLY_FRESH => {
                reply.clone()
            }
            _ => {
                let reply = read_usage();
                *last = Some((Instant::now(), generation, reply.clone()));
                reply
            }
        }
    };
    match reply {
        Reply::Usage(reply) => {
            let limits = parse_usage(&reply, group, now);
            if limits.has_windows() {
                Fetched::Limits(Box::new(limits))
            } else {
                Fetched::Unavailable(format!(
                    "Antigravity reports no usage for {}",
                    group_title(group)
                ))
            }
        }
        Reply::Unavailable(reason) => Fetched::Unavailable(reason),
        Reply::Failed(error) => Fetched::Error(error),
    }
}

/// Runs `agy usage` once.
fn read_usage() -> Reply {
    let Some(program) = HarnessResolver::resolve_antigravity_cli() else {
        return Reply::Unavailable("Antigravity CLI not found".into());
    };
    if !reports_usage(&program) {
        return Reply::Unavailable("Antigravity usage needs agy 1.5.22 or later".into());
    }
    let home = bencode_core::paths::home_os().map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let mut command = bencode_core::platform::program_command(&program);
    command
        .args(["usage", "--output-format", "json"])
        // A usage read never updates `agy` behind the user's back.
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    match run_capturing(&mut command, &home, CLI_TIMEOUT) {
        Ok((out, err)) => reply_of(&out, &err),
        Err(error) => Reply::Failed(format!("Antigravity usage: {error:#}")),
    }
}

/// What `agy usage` printed: its JSON on stdout (past any notice ahead of
/// it), or why there is none. A failed request is `Error: …` on stderr
/// alone; a failed command is a JSON reply whose status says so.
fn reply_of(out: &str, err: &str) -> Reply {
    let json = out
        .find('{')
        .zip(out.rfind('}'))
        .and_then(|(start, end)| out.get(start..=end))
        .and_then(|json| serde_json::from_str::<Value>(json).ok());
    let Some(reply) = json else {
        let error = err.trim().trim_start_matches("Error:").trim();
        return match error {
            "" => Reply::Failed("Antigravity usage could not be read".into()),
            error => failure(error),
        };
    };
    let status = reply.get("status").and_then(Value::as_str);
    if status.is_some_and(|status| status != "SUCCESS") {
        let error = reply
            .get("error")
            .and_then(|error| error.as_str().or_else(|| error.get("message")?.as_str()))
            .unwrap_or("the request failed");
        return failure(error);
    }
    Reply::Usage(reply)
}

fn failure(error: &str) -> Reply {
    if mentions_sign_in(error) {
        Reply::Unavailable("Antigravity is signed out".into())
    } else {
        Reply::Failed(format!("Antigravity usage: {error}"))
    }
}

fn mentions_sign_in(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "sign in",
        "signed in",
        "signed out",
        "log in",
        "logged in",
        "login",
        "unauthenticated",
        "credentials",
    ]
    .iter()
    .any(|needle| error.contains(needle))
}

/// `group`'s 5-hour and weekly buckets (`gemini-5h`, `gemini-weekly`) out
/// of every group's in `agy usage`'s reply. A bucket never used resets at
/// the epoch, which means no reset.
fn parse_usage(reply: &Value, group: &str, now: i64) -> ProviderRateLimits {
    let prefix = format!("{group}-");
    let buckets: Vec<&Value> = reply
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("buckets")?.as_array())
        .flatten()
        .filter(|bucket| {
            bucket
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with(&prefix))
        })
        .collect();
    let window = |name: &str, window_minutes: u32| {
        let bucket = buckets
            .iter()
            .find(|bucket| bucket.get("window").and_then(Value::as_str) == Some(name))?;
        Some(RateLimitWindow {
            used_percent: clamp_used_percent(
                (1.0 - number_field(bucket, "remaining_fraction")?) * 100.0,
            ),
            window_minutes,
            resets_at: bucket
                .get("reset_time")
                .and_then(parse_reset_timestamp)
                .filter(|at| *at > 0),
        })
    };
    ok_limits(
        window("5h", SESSION_WINDOW_MINUTES),
        window("weekly", WEEKLY_WINDOW_MINUTES),
        None,
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_reads_its_own_buckets() {
        // `agy usage --output-format json` as of 1.5.22.
        let reply = serde_json::json!({
            "status": "SUCCESS",
            "command": { "name": "usage", "data": { "groups": [
                { "name": "Gemini Models", "buckets": [
                    { "id": "gemini-weekly", "window": "weekly",
                      "remaining_fraction": 0.75, "reset_time": "2026-10-12T01:43:38Z" },
                    { "id": "gemini-5h", "window": "5h",
                      "remaining_fraction": 0.9, "reset_time": "2026-10-08T12:23:14Z" },
                ]},
                { "name": "Claude and GPT models", "buckets": [
                    { "id": "3p-weekly", "window": "weekly",
                      "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z" },
                    { "id": "3p-5h", "window": "5h", "remaining_fraction": 0 },
                ]},
            ]}},
        });
        let gemini = parse_usage(&reply, GEMINI_GROUP, 7);
        let session = gemini.session.unwrap();
        assert!((session.used_percent - 10.0).abs() < 1e-6);
        assert_eq!(session.window_minutes, SESSION_WINDOW_MINUTES);
        assert_eq!(session.resets_at, Some(1_791_462_194_000));
        assert!((gemini.weekly.unwrap().used_percent - 25.0).abs() < 1e-6);
        assert_eq!(gemini.updated_at, 7);

        let third = parse_usage(&reply, THIRD_PARTY_GROUP, 7);
        assert_eq!(third.session.unwrap().used_percent, 100.0);
        let weekly = third.weekly.unwrap();
        assert_eq!((weekly.used_percent, weekly.resets_at), (0.0, None));

        assert!(!parse_usage(&serde_json::json!({}), GEMINI_GROUP, 7).has_windows());
    }

    #[test]
    fn a_reply_is_read_past_notices_and_failures_say_why() {
        let ok = "agy 1.5.23 is available\n{\"status\":\"SUCCESS\",\"command\":{}}\n";
        assert!(matches!(reply_of(ok, ""), Reply::Usage(_)));
        assert!(matches!(reply_of("", ""), Reply::Failed(_)));
        // Cut short: a `}` only ahead of the `{`.
        assert!(matches!(reply_of("} {\"status\":", ""), Reply::Failed(_)));
        assert!(matches!(
            reply_of("", "Error: not signed in\n"),
            Reply::Unavailable(_)
        ));
        assert!(matches!(
            reply_of("", "Error: proxy refused\n"),
            Reply::Failed(error) if error == "Antigravity usage: proxy refused"
        ));
        let signed_out = r#"{"status":"ERROR","error":"You are not logged in"}"#;
        assert!(matches!(
            reply_of(signed_out, ""),
            Reply::Unavailable(reason) if reason == "Antigravity is signed out"
        ));
        let failed = r#"{"status":"ERROR","error":{"message":"quota service down"}}"#;
        assert!(matches!(
            reply_of(failed, ""),
            Reply::Failed(error) if error == "Antigravity usage: quota service down"
        ));
    }

    /// Live: runs the installed `agy usage`.
    #[test]
    #[ignore]
    fn live_usage_round_trip() {
        let now = jiff::Timestamp::now().as_millisecond();
        for group in GROUPS {
            match fetch(group, now) {
                Fetched::Limits(limits) => {
                    assert!(limits.session.is_some(), "{limits:?}");
                    println!("{group}: {limits:?}");
                }
                other => panic!("{group}: {other:?}"),
            }
        }
    }

    #[test]
    fn models_fall_into_their_group() {
        assert_eq!(group_of("antigravity:gemini-3.8-flash-high"), GEMINI_GROUP);
        assert_eq!(group_of("antigravity:claude-sonnet-4-6"), THIRD_PARTY_GROUP);
        assert_eq!(group_of("antigravity:GPT-OSS-120b"), THIRD_PARTY_GROUP);
        assert_eq!(group_of(""), GEMINI_GROUP);
    }
}
