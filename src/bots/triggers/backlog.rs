//! Event and habit triggers on Nulab Backlog, through the space connected in
//! Settings (`backlog.rs`): open issues assigned to the owner (`GET /issues`,
//! so self-assigned issues trigger too — Backlog skips `/notifications` for
//! self-assignments) and `@<bot>` in a new issue or a comment (the space's or
//! a project's activity). The parsers are pure; `poll` blocks on curl, so it
//! runs on the background executor.

use serde_json::Value;

use super::{HabitTrigger, TriggerEvent, TriggerKind, mentions};

/// Backlog's largest page for `/issues`.
const PAGE_SIZE: usize = 100;
/// Cap on pages fetched while seeding a new watch (`5 * 100 = SEEN_KEPT`).
const SEED_MAX_PAGES: usize = 5;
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

fn assigned_query(
    me: i64,
    project_id: Option<&str>,
    open_statuses: &[i64],
    offset: usize,
) -> Vec<(&'static str, String)> {
    let mut query = Vec::with_capacity(open_statuses.len() + 6);
    if let Some(id) = project_id {
        query.push(("projectId[]", id.to_string()));
    }
    for id in open_statuses {
        query.push(("statusId[]", id.to_string()));
    }
    query.push(("assigneeId[]", me.to_string()));
    query.push(("sort", "updated".to_string()));
    query.push(("order", "desc".to_string()));
    query.push(("count", PAGE_SIZE.to_string()));
    if offset > 0 {
        query.push(("offset", offset.to_string()));
    }
    query
}

/// The events `trigger` watches for; `None` while Backlog is not
/// connected. `handle` is the bot's (`mention_handle`). When `seeding` is
/// true (first poll before arming), paginates up to `SEED_MAX_PAGES` so
/// existing assigned issues beyond the first page are remembered and never
/// fire later on unrelated comments.
pub fn poll(
    trigger: &HabitTrigger,
    handle: &str,
    seeding: bool,
) -> Option<Result<Vec<TriggerEvent>, String>> {
    let (space, me) = match crate::backlog::trigger_connection()? {
        Ok(found) => found,
        Err(err) => return Some(Err(err)),
    };
    let project = trigger.target.as_str();
    let result = match trigger.kind? {
        TriggerKind::BacklogAssigned => poll_assigned(&space, me, project, seeding),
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

fn poll_assigned(
    space: &str,
    me: i64,
    project: &str,
    seeding: bool,
) -> Result<Vec<TriggerEvent>, String> {
    let (project_id, open_statuses) = crate::backlog::trigger_assigned_scope(project)?;
    let max_pages = if seeding { SEED_MAX_PAGES } else { 1 };
    let mut events = Vec::new();
    for page in 0..max_pages {
        let query = assigned_query(me, project_id.as_deref(), &open_statuses, page * PAGE_SIZE);
        let data = crate::backlog::trigger_get("/issues", &query)?;
        let raw_count = data.as_array().map_or(0, Vec::len);
        events.extend(parse_assigned(&data, space, me, project));
        if raw_count < PAGE_SIZE {
            break;
        }
    }
    Ok(events)
}

/// `GET /issues`: open issues assigned to the key's user. Uses `updated` as
/// `at` so reassigning an older issue after the trigger is armed still fires
/// once, and `updatedUser` (falling back to `createdUser`) as the actor.
pub fn parse_assigned(data: &Value, space: &str, me: i64, project: &str) -> Vec<TriggerEvent> {
    data.as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row.pointer("/status/id").and_then(Value::as_i64) != Some(crate::backlog::CLOSED_STATUS)
        })
        .filter_map(|row| {
            let key = text(row, "issueKey");
            if key.is_empty() || !in_project(&key, project) {
                return None;
            }
            let actor = row
                .get("updatedUser")
                .filter(|v| !v.is_null())
                .or_else(|| row.get("createdUser").filter(|v| !v.is_null()));
            let (author, by_owner) = person(actor, me);
            Some(TriggerEvent {
                key: format!("backlog:assigned:{}", key.to_ascii_lowercase()),
                kind: TriggerKind::BacklogAssigned,
                url: format!("https://{space}/view/{key}"),
                title: format!("{key}: {}", text(row, "summary")),
                body: text(row, "description"),
                author,
                by_owner,
                at: ms(row, "updated").or_else(|| ms(row, "created")),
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
    fn assigned_query_scopes_project_open_statuses_and_offset() {
        assert_eq!(
            assigned_query(42, Some("100"), &[1, 2, 3], 0),
            vec![
                ("projectId[]", "100".into()),
                ("statusId[]", "1".into()),
                ("statusId[]", "2".into()),
                ("statusId[]", "3".into()),
                ("assigneeId[]", "42".into()),
                ("sort", "updated".into()),
                ("order", "desc".into()),
                ("count", "100".into()),
            ]
        );
        assert_eq!(
            assigned_query(42, None, &[], 200),
            vec![
                ("assigneeId[]", "42".into()),
                ("sort", "updated".into()),
                ("order", "desc".into()),
                ("count", "100".into()),
                ("offset", "200".into()),
            ]
        );
    }

    #[test]
    fn assigned_issues_include_self_assigned_and_skip_closed() {
        let data = json!([
            {
                "id": 1,
                "issueKey": "SHOP-12",
                "summary": "Fix cart",
                "description": "steps",
                "status": {"id": 2, "name": "In Progress"},
                "createdUser": {"id": 7, "userId": "alice", "name": "Alice"},
                "updatedUser": {"id": 42, "userId": null, "name": "Me"},
                "created": "2026-11-28T01:00:00Z",
                "updated": "2026-11-29T01:00:00Z"
            },
            {
                "id": 2,
                "issueKey": "SHOP-13",
                "summary": "Done",
                "status": {"id": 4, "name": "Closed"},
                "createdUser": {"id": 7, "userId": "alice"},
                "updated": "2026-11-29T02:00:00Z"
            },
            {
                "id": 3,
                "issueKey": "OPS-1",
                "summary": "Rotate key",
                "description": null,
                "status": {"id": 1, "name": "Open"},
                "createdUser": {"id": 7, "userId": "alice", "name": "Alice"},
                "updatedUser": null,
                "created": "2026-11-29T03:00:00Z"
            }
        ]);
        let all = parse_assigned(&data, "acme.backlog.com", 42, "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].key, "backlog:assigned:shop-12");
        assert_eq!(all[0].url, "https://acme.backlog.com/view/SHOP-12");
        assert_eq!(all[0].title, "SHOP-12: Fix cart");
        assert_eq!(all[0].body, "steps");
        assert_eq!((all[0].author.as_str(), all[0].by_owner), ("Me", true));
        assert_eq!(all[0].at, Some(1_795_914_000_000));
        assert_eq!(all[1].key, "backlog:assigned:ops-1");
        assert_eq!((all[1].author.as_str(), all[1].by_owner), ("alice", false));
        assert_eq!(all[1].at, Some(1_795_921_200_000));

        let shop = parse_assigned(&data, "acme.backlog.com", 42, "shop");
        assert_eq!(shop.len(), 1);
        assert_eq!(shop[0].key, "backlog:assigned:shop-12");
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
