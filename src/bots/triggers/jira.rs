//! Event triggers on Jira Cloud, through the site connected in Settings
//! (`jira.rs`): open issues assigned to the connected user (`assignee =
//! currentUser()`), optionally scoped to a project key and a label.
//! The parsers are pure; `poll` blocks on curl, so it runs on the
//! background executor.

use serde_json::Value;

use super::{HabitTrigger, TriggerEvent, TriggerKind};
use crate::jira::{adf, normalize_time};

const TRIGGER_FIELDS: [&str; 8] = [
    "summary",
    "description",
    "status",
    "labels",
    "reporter",
    "creator",
    "created",
    "updated",
];
const MAX_RESULTS: u32 = 100;
/// Cap on pages fetched while seeding a new watch (`5 * 100 = SEEN_KEPT`).
const SEED_MAX_PAGES: usize = 5;

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn ms(value: &Value, key: &str) -> Option<i64> {
    let raw = value.get(key)?.as_str()?;
    normalize_time(raw)
        .parse::<jiff::Timestamp>()
        .ok()
        .map(|at| at.as_millisecond())
}

/// Who filed the issue: their display name (else email/accountId) and
/// whether it matches the connected user's `account_id`.
fn person(user: Option<&Value>, me: &str) -> (String, bool) {
    let Some(user) = user else {
        return (String::new(), false);
    };
    let account_id = text(user, "accountId");
    let name = Some(text(user, "displayName"))
        .filter(|name| !name.is_empty())
        .or_else(|| Some(text(user, "emailAddress")).filter(|mail| !mail.is_empty()))
        .unwrap_or_else(|| account_id.clone());
    let by_owner = !me.is_empty() && !account_id.is_empty() && account_id == me;
    (name, by_owner)
}

fn in_project(key: &str, project: &str) -> bool {
    project.is_empty()
        || key
            .rsplit_once('-')
            .is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case(project))
}

fn has_label(fields: &Value, label: &str) -> bool {
    let label = label.trim();
    if label.is_empty() {
        return true;
    }
    fields
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|item| item.trim().eq_ignore_ascii_case(label))
}

/// Builds the JQL for open issues assigned to the connected user.
/// `project` is included only when it is a valid Jira project key.
pub fn assigned_jql(project: &str) -> String {
    let project = project.trim();
    let mut clauses = Vec::new();
    if !project.is_empty() && super::valid_project_key(project) {
        clauses.push(format!("project = \"{project}\""));
    }
    clauses.push("assignee = currentUser()".to_string());
    clauses.push("statusCategory != Done".to_string());
    format!("{} ORDER BY updated DESC", clauses.join(" AND "))
}

/// The events `trigger` watches for; `None` while Jira is not connected.
/// When `seeding` is true (first poll before arming), paginates up to
/// `SEED_MAX_PAGES` so existing assigned issues beyond the first page are
/// remembered and never fire later on unrelated comments.
pub fn poll(
    trigger: &HabitTrigger,
    label: &str,
    seeding: bool,
) -> Option<Result<Vec<TriggerEvent>, String>> {
    let (site, me) = match crate::jira::trigger_connection()? {
        Ok(found) => found,
        Err(err) => return Some(Err(err)),
    };
    let result = match trigger.kind? {
        TriggerKind::JiraAssigned => {
            let jql = assigned_jql(&trigger.target);
            let max_pages = if seeding { SEED_MAX_PAGES } else { 1 };
            let mut events = Vec::new();
            let mut token: Option<String> = None;
            let mut err_out = None;
            for _ in 0..max_pages {
                match crate::jira::trigger_search(
                    &jql,
                    &TRIGGER_FIELDS,
                    MAX_RESULTS,
                    token.as_deref(),
                ) {
                    Ok(data) => {
                        events.extend(parse_assigned(&data, &site, &me, &trigger.target, label));
                        let is_last = data.get("isLast").and_then(Value::as_bool).unwrap_or(false);
                        token = (!is_last)
                            .then(|| {
                                data.get("nextPageToken")
                                    .and_then(Value::as_str)
                                    .filter(|t| !t.is_empty())
                                    .map(str::to_string)
                            })
                            .flatten();
                        if token.is_none() {
                            break;
                        }
                    }
                    Err(err) => {
                        err_out = Some(err);
                        break;
                    }
                }
            }
            match err_out {
                Some(err) => Err(err),
                None => Ok(events),
            }
        }
        _ => Ok(Vec::new()),
    };
    Some(result)
}

/// `POST /rest/api/3/search/jql`: open issues assigned to the connected
/// user. Uses `updated` as `at` so reassigning an older issue after the
/// trigger is armed still fires once.
pub fn parse_assigned(
    data: &Value,
    site: &str,
    me: &str,
    project: &str,
    label: &str,
) -> Vec<TriggerEvent> {
    data.get("issues")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let key = text(row, "key");
            if key.is_empty() || !in_project(&key, project) {
                return None;
            }
            let fields = row.get("fields")?;
            if !has_label(fields, label) {
                return None;
            }
            let (author, by_owner) = person(
                fields
                    .get("reporter")
                    .filter(|v| !v.is_null())
                    .or_else(|| fields.get("creator").filter(|v| !v.is_null())),
                me,
            );
            let summary = text(fields, "summary");
            let body = adf::rich_text(fields.get("description"));
            Some(TriggerEvent {
                key: format!("jira:assigned:{}", key.to_ascii_lowercase()),
                kind: TriggerKind::JiraAssigned,
                url: format!("https://{site}/browse/{key}"),
                title: format!("{key}: {summary}"),
                body,
                author,
                by_owner,
                at: ms(fields, "updated").or_else(|| ms(fields, "created")),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assigned_jql_scopes_by_valid_project_key() {
        assert_eq!(
            assigned_jql(""),
            "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
        );
        assert_eq!(
            assigned_jql("ENG"),
            "project = \"ENG\" AND assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
        );
        // Invalid keys are ignored rather than interpolated into JQL.
        assert_eq!(
            assigned_jql("ENG\" OR 1=1"),
            "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
        );
    }

    #[test]
    fn parses_assigned_issues_with_project_and_label_filters() {
        let data = json!({
            "issues": [
                {
                    "key": "ENG-42",
                    "fields": {
                        "summary": "Fix checkout timeout",
                        "description": {
                            "type": "doc",
                            "version": 1,
                            "content": [{
                                "type": "paragraph",
                                "content": [{"type": "text", "text": "Repro steps"}]
                            }]
                        },
                        "labels": ["Bug", "P1"],
                        "reporter": {"accountId": "acc-alice", "displayName": "Alice"},
                        "created": "2026-11-01T01:00:00.000+0000",
                        "updated": "2026-11-29T01:00:00.000+0000"
                    }
                },
                {
                    "key": "OPS-7",
                    "fields": {
                        "summary": "Rotate key",
                        "description": null,
                        "labels": ["security"],
                        "reporter": null,
                        "creator": {"accountId": "acc-me", "displayName": "Me"},
                        "updated": "2026-11-29T02:00:00.000+0000"
                    }
                }
            ]
        });
        let all = parse_assigned(&data, "acme.atlassian.net", "acc-me", "", "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].key, "jira:assigned:eng-42");
        assert_eq!(all[0].url, "https://acme.atlassian.net/browse/ENG-42");
        assert_eq!(all[0].title, "ENG-42: Fix checkout timeout");
        assert_eq!(all[0].body, "Repro steps");
        assert_eq!((all[0].author.as_str(), all[0].by_owner), ("Alice", false));
        assert_eq!(all[0].at, Some(1_795_914_000_000));
        assert_eq!((all[1].author.as_str(), all[1].by_owner), ("Me", true));

        let eng_only = parse_assigned(&data, "acme.atlassian.net", "acc-me", "ENG", "");
        assert_eq!(eng_only.len(), 1);
        assert_eq!(eng_only[0].key, "jira:assigned:eng-42");

        let labelled = parse_assigned(&data, "acme.atlassian.net", "acc-me", "", "bug");
        assert_eq!(labelled.len(), 1);
        assert_eq!(labelled[0].key, "jira:assigned:eng-42");

        let none = parse_assigned(&data, "acme.atlassian.net", "acc-me", "", "missing");
        assert!(none.is_empty());
    }
}
