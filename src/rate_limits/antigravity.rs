//! Antigravity's 5-hour and weekly usage (BenCode's own; MonoCode reads
//! none), as `agy usage --output-format json` reports it (`agy` 1.5.22 and
//! later). `agy` asks its own API with its own sign-in; BenCode reads no
//! token and calls nothing itself. Models share limits in groups (Gemini;
//! Claude and GPT), so a snapshot is one group's.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use super::{
    Fetched, ProviderRateLimits, RateLimitWindow, SESSION_WINDOW_MINUTES, WEEKLY_WINDOW_MINUTES,
    clamp_used_percent, number_field, ok_limits, parse_reset_timestamp,
};
use crate::harness::probe::run_to_end;
use crate::harness::resolver::HarnessResolver;

const CLI_TIMEOUT: Duration = Duration::from_secs(20);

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
    let Some(program) = HarnessResolver::resolve_antigravity_cli() else {
        return Fetched::Unavailable("Antigravity CLI not found".into());
    };
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let mut command = Command::new(&program);
    command
        .args(["usage", "--output-format", "json"])
        // A usage read never updates `agy` behind the user's back.
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let reply = match run_to_end(&mut command, &home, CLI_TIMEOUT) {
        Ok(out) => serde_json::from_str::<Value>(out.trim()).ok(),
        Err(error) => return Fetched::Error(format!("Antigravity usage: {error:#}")),
    };
    let Some(reply) = reply else {
        // It prints its failures on stderr; one before 1.5.22 knows no
        // `usage` at all.
        return Fetched::Error(
            "Antigravity usage could not be read (needs a signed-in agy 1.5.22 or later)".into(),
        );
    };
    let limits = parse_usage(&reply, group, now);
    if limits.has_windows() {
        Fetched::Limits(Box::new(limits))
    } else {
        Fetched::Error("Antigravity usage response was unexpected".into())
    }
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
