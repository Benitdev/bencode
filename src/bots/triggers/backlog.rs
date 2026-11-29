//! Habit triggers on Nulab Backlog, through the space connected in
//! Settings (`backlog.rs`): issues assigned to the owner (the owner's
//! notifications, read but never marked read) and `@<bot>` in a new issue
//! or a comment (the space's or a project's activity). The parsers are
//! pure; `poll` blocks on curl, so it runs on the background executor.

use serde_json::Value;

use super::{HabitTrigger, TriggerEvent, TriggerKind, mentions};

/// Backlog's notification reason for "assigned to you".
const REASON_ASSIGNED: i64 = 1;
/// Backlog's activity types: an issue added, a comment on one.
const ACTIVITY_ISSUE_ADDED: i64 = 1;
const ACTIVITY_COMMENTED: i64 = 3;

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn ms(value: &Value, key: &str) -> Option<i64> {
    value
        .get(key)?
        .as_str()?
        .parse::<jiff::Timestamp>()
        .ok()
        .map(|at| at.as_millisecond())
}

/// Who did it: their login (`userId`, else their name) and whether it is
/// the key's own user.
fn person(user: Option<&Value>, me: i64) -> (String, bool) {
    let Some(user) = user else {
        return (String::new(), false);
    };
    let login = Some(text(user, "userId"))
        .filter(|login| !login.is_empty())
        .unwrap_or_else(|| text(user, "name"));
    (login, user.get("id").and_then(Value::as_i64) == Some(me))
}

fn in_project(key: &str, project: &str) -> bool {
    project.is_empty()
        || key
            .rsplit_once('-')
            .is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case(project))
}

/// The events `trigger` watches for; `None` while Backlog is not
/// connected. `handle` is the bot's (`mention_handle`).
pub fn poll(trigger: &HabitTrigger, handle: &str) -> Option<Result<Vec<TriggerEvent>, String>> {
    let (space, me) = match crate::backlog::trigger_connection()? {
        Ok(found) => found,
        Err(err) => return Some(Err(err)),
    };
    let project = trigger.target.as_str();
    let result = match trigger.kind? {
        TriggerKind::BacklogAssigned => crate::backlog::trigger_get(
            "/notifications",
            &[("count", "100".into()), ("order", "desc".into())],
        )
        .map(|data| parse_assigned(&data, &space, me, project)),
        TriggerKind::BacklogMention => {
            // The key was checked as a project key (`valid_project_key`).
            let path = if project.is_empty() {
                "/space/activities".to_string()
            } else {
                format!("/projects/{project}/activities")
            };
            crate::backlog::trigger_get(
                &path,
                &[
                    ("activityTypeId[]", ACTIVITY_ISSUE_ADDED.to_string()),
                    ("activityTypeId[]", ACTIVITY_COMMENTED.to_string()),
                    ("count", "100".into()),
                    ("order", "desc".into()),
                ],
            )
            .map(|data| parse_mentions(&data, &space, handle, me))
        }
        _ => Ok(Vec::new()),
    };
    Some(result)
}

/// `GET /notifications`: the issues assigned to the key's user, asked by
/// whoever assigned them.
pub fn parse_assigned(data: &Value, space: &str, me: i64, project: &str) -> Vec<TriggerEvent> {
    data.as_array()
        .into_iter()
        .flatten()
        .filter(|row| row.get("reason").and_then(Value::as_i64) == Some(REASON_ASSIGNED))
        .filter_map(|row| {
            let id = row.get("id")?.as_i64()?;
            let issue = row.get("issue")?;
            let key = text(issue, "issueKey");
            if key.is_empty() || !in_project(&key, project) {
                return None;
            }
            let (author, by_owner) = person(row.get("sender"), me);
            Some(TriggerEvent {
                key: format!("backlog:notification:{id}"),
                kind: TriggerKind::BacklogAssigned,
                url: format!("https://{space}/view/{key}"),
                title: format!("{key}: {}", text(issue, "summary")),
                body: text(issue, "description"),
                author,
                by_owner,
                at: ms(row, "created"),
            })
        })
        .collect()
}

/// `GET /space/activities` (or a project's): new issues and comments
/// that say `@handle`.
pub fn parse_mentions(data: &Value, space: &str, handle: &str, me: i64) -> Vec<TriggerEvent> {
    data.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let kind = row.get("type")?.as_i64()?;
            let content = row.get("content")?;
            let project = row.pointer("/project/projectKey")?.as_str()?;
            let key = format!("{project}-{}", content.get("key_id")?.as_i64()?);
            let summary = text(content, "summary");
            let (event_key, url, title, body) = match kind {
                ACTIVITY_COMMENTED => {
                    let comment = content.get("comment")?;
                    let id = comment.get("id")?.as_i64()?;
                    (
                        format!("backlog:comment:{id}"),
                        format!("https://{space}/view/{key}#comment-{id}"),
                        format!("Comment on {key}: {summary}"),
                        text(comment, "content"),
                    )
                }
                ACTIVITY_ISSUE_ADDED => (
                    format!("backlog:issue:{key}"),
                    format!("https://{space}/view/{key}"),
                    format!("{key}: {summary}"),
                    text(content, "description"),
                ),
                _ => return None,
            };
            if !mentions(&body, handle)
                && !(kind == ACTIVITY_ISSUE_ADDED && mentions(&summary, handle))
            {
                return None;
            }
            let (author, by_owner) = person(row.get("createdUser"), me);
            Some(TriggerEvent {
                key: event_key,
                kind: TriggerKind::BacklogMention,
                url,
                title,
                body,
                author,
                by_owner,
                at: ms(row, "created"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assignments_are_asked_by_whoever_assigned() {
        let data = json!([
            {"id":1,"reason":1,"issue":{"issueKey":"SHOP-12","summary":"Fix cart","description":"steps"},
             "sender":{"id":7,"userId":"alice","name":"Alice"},"created":"2026-11-29T01:00:00Z"},
            {"id":2,"reason":2,"issue":{"issueKey":"SHOP-13","summary":"c"},"sender":{"id":7}},
            {"id":3,"reason":1,"issue":{"issueKey":"OPS-1","summary":"o"},"sender":{"id":42,"userId":null,"name":"Me"}}
        ]);
        let all = parse_assigned(&data, "acme.backlog.com", 42, "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].key, "backlog:notification:1");
        assert_eq!(all[0].url, "https://acme.backlog.com/view/SHOP-12");
        assert_eq!(all[0].title, "SHOP-12: Fix cart");
        assert_eq!((all[0].author.as_str(), all[0].by_owner), ("alice", false));
        assert_eq!((all[1].author.as_str(), all[1].by_owner), ("Me", true));
        let shop = parse_assigned(&data, "acme.backlog.com", 42, "shop");
        assert_eq!(shop.len(), 1);
    }

    #[test]
    fn mentions_come_from_comments_and_new_issues() {
        let data = json!([
            {"id":1,"type":3,"project":{"projectKey":"SHOP"},
             "content":{"key_id":12,"summary":"Fix cart","comment":{"id":99,"content":"@scout can you check?"}},
             "createdUser":{"id":42,"userId":"me"},"created":"2026-11-29T01:00:00Z"},
            {"id":2,"type":3,"project":{"projectKey":"SHOP"},
             "content":{"key_id":12,"summary":"Fix cart","comment":{"id":100,"content":"no ask"}},
             "createdUser":{"id":7,"userId":"alice"}},
            {"id":3,"type":1,"project":{"projectKey":"SHOP"},
             "content":{"key_id":13,"summary":"@scout triage","description":""},
             "createdUser":{"id":7,"userId":"alice"}},
            {"id":4,"type":2,"project":{"projectKey":"SHOP"},"content":{"key_id":14}}
        ]);
        let found = parse_mentions(&data, "acme.backlog.com", "scout", 42);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].key, "backlog:comment:99");
        assert_eq!(
            found[0].url,
            "https://acme.backlog.com/view/SHOP-12#comment-99"
        );
        assert!(found[0].by_owner);
        assert_eq!(found[1].key, "backlog:issue:SHOP-13");
        assert_eq!(
            (found[1].author.as_str(), found[1].by_owner),
            ("alice", false)
        );
    }
}
