//! Event and habit triggers on Nulab Backlog, through the space connected in
//! Settings (`backlog.rs`): open issues assigned to the owner (`GET /issues`
//! plus `/issues/{key}/comments` to resolve the actual assignment changeLog,
//! so self-assigned issues, re-assignments, and habit allowlists all work
//! accurately) and `@<bot>` in a new issue or a comment (the space's or a
//! project's activity). The parsers are pure; `poll` blocks on curl, so it
//! runs on the background executor.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde_json::Value;

use super::{HabitTrigger, OVERLAP_MS, TriggerEvent, TriggerKind, mentions};

/// Backlog's largest page for `/issues` and `/comments`.
const PAGE_SIZE: usize = 100;
/// Cap on pages fetched for `/issues` when scanning updated assignments.
const MAX_ISSUE_PAGES: usize = 5;
/// Cap on comment pages scanned per candidate issue to locate the latest
/// `assigner` changeLog entry.
const MAX_COMMENT_PAGES: usize = 5;
/// Bound on cached assignment lookups keyed by `(space, me, issue_key)`.
const ASSIGNMENT_CACHE_CAP: usize = 512;
/// Backlog's activity types: an issue added, a comment on one.
const ACTIVITY_ISSUE_ADDED: i64 = 1;
const ACTIVITY_COMMENTED: i64 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Assignment {
    /// Assigned via a comment/update (`changeLog` entry with `field == "assigner"`).
    Comment {
        id: i64,
        author: String,
        by_owner: bool,
        at: Option<i64>,
    },
    /// Assigned when the issue was created (no `assigner` changeLog entry in history).
    AtCreation,
    /// Latest `assigner` changeLog cleared the assignee (unassigned mid-poll).
    Unassigned,
    /// Reached comments older than the cutoff without finding an `assigner` change.
    BeforeCutoff(i64),
    /// Exceeded `MAX_COMMENT_PAGES` without reaching the assignment or cutoff.
    Unknown,
}

#[derive(Clone, Debug)]
struct CachedAssignment {
    updated: String,
    assignment: Assignment,
}

type AssignmentCacheKey = (String, i64, String);
type AssignmentCache = HashMap<AssignmentCacheKey, CachedAssignment>;

static ASSIGNMENT_CACHE: LazyLock<Mutex<AssignmentCache>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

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

/// The events `trigger` watches for; `None` while Backlog is not connected.
/// `handle` is the bot's (`mention_handle`). `armed_at` is `None` while
/// seeding a new watch, and `Some(ms)` once armed.
pub fn poll(
    trigger: &HabitTrigger,
    handle: &str,
    armed_at: Option<i64>,
    now: i64,
) -> Option<Result<Vec<TriggerEvent>, String>> {
    let (space, me) = match crate::backlog::trigger_connection()? {
        Ok(found) => found,
        Err(err) => return Some(Err(err)),
    };
    let project = trigger.target.as_str();
    let result = match trigger.kind? {
        TriggerKind::BacklogAssigned => poll_assigned(&space, me, project, armed_at, now),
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
    armed_at: Option<i64>,
    now: i64,
) -> Result<Vec<TriggerEvent>, String> {
    let (project_id, open_statuses) = crate::backlog::trigger_assigned_scope(project)?;
    // Once armed, an issue whose `updated` predates `armed_at` cannot have
    // been assigned at or after `armed_at`. While seeding (`armed_at == None`),
    // inspect only issues touched within `OVERLAP_MS` to absorb clock skew.
    let cutoff = armed_at.unwrap_or_else(|| now.saturating_sub(OVERLAP_MS));
    let mut events = Vec::new();
    for page in 0..MAX_ISSUE_PAGES {
        let query = assigned_query(me, project_id.as_deref(), &open_statuses, page * PAGE_SIZE);
        let data = crate::backlog::trigger_get("/issues", &query)?;
        let rows = data.as_array().map(Vec::as_slice).unwrap_or_default();
        let mut reached_older = false;
        for row in rows {
            if let Some(updated_at) = ms(row, "updated").or_else(|| ms(row, "created"))
                && updated_at < cutoff
            {
                reached_older = true;
                break;
            }
            if row.pointer("/status/id").and_then(Value::as_i64)
                == Some(crate::backlog::CLOSED_STATUS)
            {
                continue;
            }
            let key = text(row, "issueKey");
            if key.is_empty() || !in_project(&key, project) {
                continue;
            }
            let updated_str = text(row, "updated");
            let assignment = resolve_assignment(space, me, &key, &updated_str, cutoff)?;
            if let Some(event) = build_assigned_event(row, space, me, project, &assignment) {
                events.push(event);
            }
        }
        if reached_older || rows.len() < PAGE_SIZE {
            break;
        }
    }
    Ok(events)
}

fn cached_assignment(
    space: &str,
    me: i64,
    key: &str,
    updated: &str,
    cutoff: i64,
) -> Option<Assignment> {
    if updated.is_empty() {
        return None;
    }
    let cache = ASSIGNMENT_CACHE.lock().ok()?;
    let entry = cache.get(&(space.to_string(), me, key.to_string()))?;
    if entry.updated != updated {
        return None;
    }
    match &entry.assignment {
        Assignment::BeforeCutoff(oldest) if *oldest >= cutoff => None,
        Assignment::Unknown => None,
        other => Some(other.clone()),
    }
}

fn store_assignment(space: &str, me: i64, key: &str, updated: &str, assignment: &Assignment) {
    if updated.is_empty() || matches!(assignment, Assignment::Unknown) {
        return;
    }
    let Ok(mut cache) = ASSIGNMENT_CACHE.lock() else {
        return;
    };
    if cache.len() >= ASSIGNMENT_CACHE_CAP {
        cache.clear();
    }
    cache.insert(
        (space.to_string(), me, key.to_string()),
        CachedAssignment {
            updated: updated.to_string(),
            assignment: assignment.clone(),
        },
    );
}

fn resolve_assignment(
    space: &str,
    me: i64,
    key: &str,
    updated: &str,
    cutoff: i64,
) -> Result<Assignment, String> {
    if let Some(hit) = cached_assignment(space, me, key, updated, cutoff) {
        return Ok(hit);
    }
    let assignment = fetch_assignment(key, me, cutoff)?;
    store_assignment(space, me, key, updated, &assignment);
    Ok(assignment)
}

fn fetch_assignment(key: &str, me: i64, cutoff: i64) -> Result<Assignment, String> {
    let path = format!("/issues/{key}/comments");
    let mut max_id: Option<i64> = None;
    for _ in 0..MAX_COMMENT_PAGES {
        let mut query = vec![
            ("count", PAGE_SIZE.to_string()),
            ("order", "desc".to_string()),
        ];
        if let Some(id) = max_id {
            query.push(("maxId", id.to_string()));
        }
        let data = crate::backlog::trigger_get(&path, &query)?;
        match scan_comments_for_assignment(&data, me, cutoff) {
            CommentScan::Found(assignment) => return Ok(assignment),
            CommentScan::More { next_max_id } => {
                if max_id.is_some_and(|prev| next_max_id >= prev) {
                    return Ok(Assignment::Unknown);
                }
                max_id = Some(next_max_id);
            }
        }
    }
    Ok(Assignment::Unknown)
}

#[derive(Debug, PartialEq, Eq)]
enum CommentScan {
    Found(Assignment),
    More { next_max_id: i64 },
}

/// Scans one newest-first page of `/issues/{key}/comments` for the latest
/// `changeLog` entry with `field == "assigner"`.
fn scan_comments_for_assignment(data: &Value, me: i64, cutoff: i64) -> CommentScan {
    let rows = data.as_array().map(Vec::as_slice).unwrap_or_default();
    for comment in rows {
        let Some(changes) = comment.get("changeLog").and_then(Value::as_array) else {
            continue;
        };
        if let Some(change) = changes
            .iter()
            .find(|c| c.get("field").and_then(Value::as_str) == Some("assigner"))
        {
            let new_val = change
                .get("newValue")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if new_val.is_empty() {
                return CommentScan::Found(Assignment::Unassigned);
            }
            if let Some(id) = comment.get("id").and_then(Value::as_i64) {
                let (author, by_owner) = person(comment.get("createdUser"), me);
                return CommentScan::Found(Assignment::Comment {
                    id,
                    author,
                    by_owner,
                    at: ms(comment, "created"),
                });
            }
        }
    }
    if rows.len() < PAGE_SIZE {
        return CommentScan::Found(Assignment::AtCreation);
    }
    let Some(last) = rows.last() else {
        return CommentScan::Found(Assignment::AtCreation);
    };
    if let Some(oldest_at) = ms(last, "created")
        && oldest_at < cutoff
    {
        return CommentScan::Found(Assignment::BeforeCutoff(oldest_at));
    }
    // Backlog's `maxId` cursor is exclusive (`id < maxId`), so pass the
    // lowest seen comment id directly without subtracting 1.
    match last.get("id").and_then(Value::as_i64) {
        Some(id) if id > 0 => CommentScan::More { next_max_id: id },
        _ => CommentScan::Found(Assignment::Unknown),
    }
}

/// Builds a `TriggerEvent` for an open assigned issue given its resolved
/// [`Assignment`] (either the latest `assigner` changeLog comment or issue
/// creation).
fn build_assigned_event(
    row: &Value,
    space: &str,
    me: i64,
    project: &str,
    assignment: &Assignment,
) -> Option<TriggerEvent> {
    if row.pointer("/status/id").and_then(Value::as_i64) == Some(crate::backlog::CLOSED_STATUS) {
        return None;
    }
    let key = text(row, "issueKey");
    if key.is_empty() || !in_project(&key, project) {
        return None;
    }
    let (event_key, author, by_owner, at) = match assignment {
        Assignment::Comment {
            id,
            author,
            by_owner,
            at,
        } => (
            format!("backlog:assigned:{}:comment:{id}", key.to_ascii_lowercase()),
            author.clone(),
            *by_owner,
            *at,
        ),
        Assignment::AtCreation => {
            let (author, by_owner) = person(row.get("createdUser"), me);
            (
                format!("backlog:assigned:{}:created", key.to_ascii_lowercase()),
                author,
                by_owner,
                ms(row, "created"),
            )
        }
        Assignment::Unassigned | Assignment::BeforeCutoff(_) | Assignment::Unknown => return None,
    };
    Some(TriggerEvent {
        key: event_key,
        kind: TriggerKind::BacklogAssigned,
        url: format!("https://{space}/view/{key}"),
        title: format!("{key}: {}", text(row, "summary")),
        body: text(row, "description"),
        author,
        by_owner,
        at,
    })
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
    use crate::bots::triggers::{sift, sift_with_anyone};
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
    fn assignment_uses_assigner_changelog_even_after_later_edits() {
        let issue = json!({
            "issueKey": "SHOP-12",
            "summary": "Fix cart",
            "description": "steps",
            "status": {"id": 2, "name": "In Progress"},
            "createdUser": {"id": 99, "userId": "stranger", "name": "Stranger"},
            "updatedUser": {"id": 99, "userId": "stranger", "name": "Stranger"},
            "created": "2026-11-28T01:00:00Z",
            "updated": "2026-11-29T05:00:00Z"
        });
        let comments = json!([
            {
                "id": 502,
                "createdUser": {"id": 99, "userId": "stranger", "name": "Stranger"},
                "created": "2026-11-29T05:00:00Z",
                "changeLog": [{"field": "description", "originalValue": "a", "newValue": "b"}]
            },
            {
                "id": 501,
                "createdUser": {"id": 42, "userId": null, "name": "Me"},
                "created": "2026-11-29T02:00:00Z",
                "changeLog": [{"field": "assigner", "originalValue": "", "newValue": "Me"}]
            }
        ]);
        let armed_at = "2026-11-29T01:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        let CommentScan::Found(assignment) = scan_comments_for_assignment(&comments, 42, armed_at)
        else {
            panic!("expected assignment");
        };
        let event =
            build_assigned_event(&issue, "acme.backlog.com", 42, "shop", &assignment).unwrap();
        assert_eq!(event.key, "backlog:assigned:shop-12:comment:501");
        assert_eq!((event.author.as_str(), event.by_owner), ("Me", true));
        assert_eq!(event.at, ms(&comments[1], "created"));

        // Habit allowlist still accepts owner's self-assignment despite stranger's later edit.
        let armed = sift(None, "fp", vec![], &[], armed_at);
        let polled = sift(
            Some(&armed.watch),
            "fp",
            vec![event],
            &[],
            armed_at + 60_000,
        );
        assert_eq!(polled.run.len(), 1);
        assert!(polled.refused.is_empty());
    }

    #[test]
    fn reassignment_creates_new_event_key_and_fires_again() {
        let issue = json!({
            "issueKey": "SHOP-12",
            "summary": "Fix cart",
            "status": {"id": 1, "name": "Open"},
            "createdUser": {"id": 7, "userId": "alice"},
            "created": "2026-11-28T01:00:00Z",
            "updated": "2026-11-29T04:00:00Z"
        });
        let first_comments = json!([{
            "id": 10,
            "createdUser": {"id": 7, "userId": "alice"},
            "created": "2026-11-29T00:30:00Z",
            "changeLog": [{"field": "assigner", "originalValue": "", "newValue": "Me"}]
        }]);
        let reassigned_comments = json!([
            {
                "id": 20,
                "createdUser": {"id": 7, "userId": "alice"},
                "created": "2026-11-29T04:00:00Z",
                "changeLog": [{"field": "assigner", "originalValue": "", "newValue": "Me"}]
            },
            {
                "id": 15,
                "createdUser": {"id": 7, "userId": "alice"},
                "created": "2026-11-29T03:00:00Z",
                "changeLog": [{"field": "assigner", "originalValue": "Me", "newValue": ""}]
            },
            first_comments[0].clone()
        ]);
        let armed_at = "2026-11-29T01:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        let CommentScan::Found(first) = scan_comments_for_assignment(&first_comments, 42, armed_at)
        else {
            panic!("expected first assignment");
        };
        let first_ev = build_assigned_event(&issue, "acme.backlog.com", 42, "", &first).unwrap();
        let seeded = sift_with_anyone(None, "fp", vec![first_ev], &[], true, armed_at);

        let CommentScan::Found(second) =
            scan_comments_for_assignment(&reassigned_comments, 42, armed_at)
        else {
            panic!("expected reassignment");
        };
        let second_ev = build_assigned_event(&issue, "acme.backlog.com", 42, "", &second).unwrap();
        assert_eq!(second_ev.key, "backlog:assigned:shop-12:comment:20");
        let polled = sift_with_anyone(
            Some(&seeded.watch),
            "fp",
            vec![second_ev],
            &[],
            true,
            armed_at + 4 * 3_600_000,
        );
        assert_eq!(polled.run.len(), 1);
    }

    #[test]
    fn editing_old_unseeded_issue_does_not_fire_when_assigned_before_arm() {
        let issue = json!({
            "issueKey": "SHOP-501",
            "summary": "Legacy task",
            "status": {"id": 2, "name": "In Progress"},
            "createdUser": {"id": 7, "userId": "alice"},
            "created": "2026-01-10T00:00:00Z",
            "updated": "2026-11-29T05:00:00Z"
        });
        let comments = json!([{
            "id": 900,
            "createdUser": {"id": 7, "userId": "alice"},
            "created": "2026-11-29T05:00:00Z",
            "changeLog": [{"field": "status", "originalValue": "Open", "newValue": "In Progress"}]
        }]);
        let armed_at = "2026-11-29T01:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        let CommentScan::Found(assignment) = scan_comments_for_assignment(&comments, 42, armed_at)
        else {
            panic!("expected AtCreation");
        };
        assert_eq!(assignment, Assignment::AtCreation);
        let event = build_assigned_event(&issue, "acme.backlog.com", 42, "", &assignment).unwrap();
        assert_eq!(event.key, "backlog:assigned:shop-501:created");
        assert_eq!(event.at, ms(&issue, "created"));

        let armed = sift_with_anyone(None, "fp", vec![], &[], true, armed_at);
        let polled = sift_with_anyone(
            Some(&armed.watch),
            "fp",
            vec![event],
            &[],
            true,
            armed_at + 5 * 3_600_000,
        );
        assert!(polled.run.is_empty());
    }

    #[test]
    fn closed_and_unassigned_issues_are_skipped_and_long_history_stops_at_cutoff() {
        let closed = json!({
            "issueKey": "SHOP-13",
            "summary": "Done",
            "status": {"id": 4, "name": "Closed"},
            "createdUser": {"id": 7, "userId": "alice"},
            "created": "2026-11-29T02:00:00Z"
        });
        assert!(
            build_assigned_event(&closed, "acme.backlog.com", 42, "", &Assignment::AtCreation)
                .is_none()
        );

        let unassigned_comments = json!([{
            "id": 77,
            "createdUser": {"id": 7, "userId": "alice"},
            "created": "2026-11-29T02:00:00Z",
            "changeLog": [{"field": "assigner", "originalValue": "Me", "newValue": ""}]
        }]);
        assert_eq!(
            scan_comments_for_assignment(&unassigned_comments, 42, 0),
            CommentScan::Found(Assignment::Unassigned)
        );

        // A full page of 100 comments whose oldest entry predates cutoff stops early.
        let cutoff = "2026-11-29T01:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        let page: Vec<Value> = (0..PAGE_SIZE)
            .map(|i| {
                json!({
                    "id": 1000 - i as i64,
                    "createdUser": {"id": 7, "userId": "alice"},
                    "created": if i + 1 == PAGE_SIZE { "2026-11-28T00:00:00Z" } else { "2026-11-29T02:00:00Z" },
                    "changeLog": []
                })
            })
            .collect();
        assert!(matches!(
            scan_comments_for_assignment(&Value::Array(page), 42, cutoff),
            CommentScan::Found(Assignment::BeforeCutoff(_))
        ));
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
