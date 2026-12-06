//! Habit triggers on GitHub, through the signed-in `gh` (`github::gh` as
//! the account of the home folder, the one with no project of its own):
//! pull requests opened in a repository, failing checks on the owner's
//! open pull requests, and `@<bot>` or `bot:<bot>` in a repository's
//! issues and pull requests. The parsers are pure; `poll` blocks on `gh`,
//! so it runs on the background executor.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{HabitTrigger, TriggerEvent, TriggerKind, ask_label, mentions};

/// The account `gh` uses outside any project.
fn home() -> PathBuf {
    bencode_core::paths::home_os().map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

fn gh(cwd: &Path, args: &[&str]) -> Result<String, String> {
    crate::github::gh(cwd, args)
}

fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .map(|at| at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

fn ms(value: &Value, key: &str) -> Option<i64> {
    value
        .get(key)?
        .as_str()?
        .parse::<jiff::Timestamp>()
        .ok()
        .map(|at| at.as_millisecond())
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn login(value: &Value, key: &str) -> String {
    value
        .get(key)
        .map(|user| text(user, "login"))
        .unwrap_or_default()
}

/// Cap on pages fetched while seeding a new watch (`5 * 100 = SEEN_KEPT`).
const SEED_MAX_PAGES: usize = 5;

/// The events `trigger` watches for, since `since` where the source can
/// say; `known` names event keys already handled, so a label is traced to
/// whoever added it only once. `handle` is the bot's (`mention_handle`).
pub fn poll(
    trigger: &HabitTrigger,
    handle: &str,
    since: i64,
    known: &dyn Fn(&str) -> bool,
) -> Result<Vec<TriggerEvent>, String> {
    poll_in(&home(), trigger, handle, since, "", false, known)
}

/// Like [`poll`], running `gh` in `cwd` so the project's configured GitHub
/// account is used, and optionally filtering assigned issues by `label`.
/// When `seeding` is true (first poll before arming), `GitHubAssigned`
/// paginates up to `SEED_MAX_PAGES` so older assigned issues are remembered.
pub fn poll_in(
    cwd: &Path,
    trigger: &HabitTrigger,
    handle: &str,
    since: i64,
    label: &str,
    seeding: bool,
    known: &dyn Fn(&str) -> bool,
) -> Result<Vec<TriggerEvent>, String> {
    let Some(kind) = trigger.kind else {
        return Ok(Vec::new());
    };
    let owner = crate::github::viewer_login(cwd)?;
    let repo = trigger.target.as_str();
    match kind {
        TriggerKind::PrOpened => {
            let out = gh(
                cwd,
                &[
                    "pr",
                    "list",
                    "--repo",
                    repo,
                    "--state",
                    "all",
                    "--limit",
                    "30",
                    "--json",
                    "number,title,url,body,author,createdAt",
                ],
            )?;
            parse_prs(&out, repo, &owner)
        }
        TriggerKind::ChecksFailed => {
            let mut search = format!("is:pr is:open archived:false author:{owner}");
            if !repo.is_empty() {
                search.push_str(&format!(" repo:{repo}"));
            }
            let out = gh(
                cwd,
                &[
                    "api",
                    "graphql",
                    "-f",
                    &format!("query={CHECKS_QUERY}"),
                    "-f",
                    &format!("q={search}"),
                ],
            )?;
            parse_failing(&out, &owner)
        }
        TriggerKind::GitHubAssigned => {
            let mut search =
                format!("is:issue is:open archived:false assignee:{owner} sort:updated-desc");
            if !repo.is_empty() {
                search.push_str(&format!(" repo:{repo}"));
            }
            let max_pages = if seeding { SEED_MAX_PAGES } else { 1 };
            let mut all = Vec::new();
            let mut cursor: Option<String> = None;
            for _ in 0..max_pages {
                let query_arg = format!("query={ASSIGNED_ISSUES_QUERY}");
                let q_arg = format!("q={search}");
                let after_arg = cursor.as_deref().map(|c| format!("after={c}"));
                let mut args = vec!["api", "graphql", "-f", &query_arg, "-f", &q_arg];
                if let Some(after) = after_arg.as_deref() {
                    args.push("-f");
                    args.push(after);
                }
                let out = gh(cwd, &args)?;
                let (page, next) = parse_assigned_page(&out, &owner, label)?;
                all.extend(page);
                cursor = next;
                if cursor.is_none() {
                    break;
                }
            }
            Ok(all)
        }
        TriggerKind::GitHubMention => {
            let since = iso(since);
            let comments = gh(
                cwd,
                &[
                    "api",
                    &format!(
                        "repos/{repo}/issues/comments?since={since}&sort=updated&direction=desc&per_page=100"
                    ),
                ],
            )?;
            let mut events = parse_comments(&comments, repo, handle, &owner)?;
            let issues = gh(
                cwd,
                &[
                    "api",
                    &format!(
                        "repos/{repo}/issues?state=open&since={since}&sort=updated&direction=desc&per_page=100"
                    ),
                ],
            )?;
            let (asked, labelled) = parse_issues(&issues, repo, handle, &owner)?;
            events.extend(asked);
            for mut event in labelled {
                if !known(&event.key) {
                    // Whoever added the label asked, not the issue's author.
                    let number = event.key.rsplit('#').next().unwrap_or_default();
                    let number = number.split(':').next().unwrap_or_default();
                    let trail = gh(
                        cwd,
                        &[
                            "api",
                            &format!("repos/{repo}/issues/{number}/events?per_page=100"),
                        ],
                    )?;
                    if let Some((by, at)) = labeler(&trail, &ask_label(handle)) {
                        event.by_owner = by.eq_ignore_ascii_case(&owner);
                        event.author = by;
                        event.at = at;
                    }
                }
                events.push(event);
            }
            Ok(events)
        }
        TriggerKind::BacklogAssigned | TriggerKind::BacklogMention | TriggerKind::JiraAssigned => {
            Ok(Vec::new())
        }
    }
}

const ASSIGNED_ISSUES_QUERY: &str = "query($q: String!, $after: String) { search(query: $q, type: ISSUE, first: 100, after: $after) { \
    pageInfo { hasNextPage endCursor } \
    nodes { ... on Issue { number title url body updatedAt createdAt \
    author { login } repository { nameWithOwner } \
    labels(first: 20) { nodes { name } } \
    timelineItems(itemTypes: [ASSIGNED_EVENT], last: 1) { nodes { ... on AssignedEvent { createdAt } } } } } } }";

const CHECKS_QUERY: &str = "query($q: String!) { search(query: $q, type: ISSUE, first: 30) { \
    nodes { ... on PullRequest { number title url body headRefOid \
    repository { nameWithOwner } \
    commits(last: 1) { nodes { commit { statusCheckRollup { state \
    contexts(first: 50) { nodes { __typename \
    ... on CheckRun { name conclusion detailsUrl } \
    ... on StatusContext { context state targetUrl } } } } } } } } } } }";

/// `gh pr list --json number,title,url,body,author,createdAt`.
pub fn parse_prs(json: &str, repo: &str, owner: &str) -> Result<Vec<TriggerEvent>, String> {
    let rows: Value = serde_json::from_str(json).map_err(|_| "gh sent unreadable PRs")?;
    Ok(rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pr| {
            let number = pr.get("number")?.as_i64()?;
            let author = login(pr, "author");
            Some(TriggerEvent {
                key: format!("github:pr:{}#{number}", repo.to_ascii_lowercase()),
                kind: TriggerKind::PrOpened,
                url: text(pr, "url"),
                title: format!("{repo}#{number}: {}", text(pr, "title")),
                body: text(pr, "body"),
                by_owner: author.eq_ignore_ascii_case(owner),
                author,
                at: ms(pr, "createdAt"),
            })
        })
        .collect())
}

/// The search for the owner's open pull requests: one event per failing
/// head commit, so a new push that fails again asks again.
pub fn parse_failing(json: &str, owner: &str) -> Result<Vec<TriggerEvent>, String> {
    let data: Value = serde_json::from_str(json).map_err(|_| "gh sent an unreadable search")?;
    if let Some(error) = data
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|errors| errors.first())
    {
        return Err(format!("GitHub: {}", text(error, "message")));
    }
    let nodes = data
        .pointer("/data/search/nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(nodes
        .iter()
        .filter_map(|pr| {
            let rollup = pr.pointer("/commits/nodes/0/commit/statusCheckRollup")?;
            let state = rollup.get("state")?.as_str()?;
            if !matches!(state, "FAILURE" | "ERROR") {
                return None;
            }
            let number = pr.get("number")?.as_i64()?;
            let repo = pr.pointer("/repository/nameWithOwner")?.as_str()?;
            let failing: Vec<String> = rollup
                .pointer("/contexts/nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|check| {
                    let (name, outcome, link) = match check.get("__typename")?.as_str()? {
                        "CheckRun" => ("name", "conclusion", "detailsUrl"),
                        _ => ("context", "state", "targetUrl"),
                    };
                    let outcome = check.get(outcome)?.as_str()?;
                    matches!(
                        outcome,
                        "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED"
                    )
                    .then(|| {
                        format!(
                            "- {} ({}): {}",
                            text(check, name),
                            outcome.to_lowercase(),
                            text(check, link)
                        )
                    })
                })
                .collect();
            let sha = text(pr, "headRefOid");
            Some(TriggerEvent {
                key: format!("github:checks:{}#{number}@{sha}", repo.to_ascii_lowercase()),
                kind: TriggerKind::ChecksFailed,
                url: text(pr, "url"),
                title: format!("{repo}#{number}: {}", text(pr, "title")),
                body: format!(
                    "Checks failing on {}:\n{}",
                    sha.get(..7).unwrap_or(&sha),
                    failing.join("\n")
                ),
                author: owner.to_string(),
                by_owner: true,
                at: None,
            })
        })
        .collect())
}

/// `ASSIGNED_ISSUES_QUERY`: open issues assigned to `owner`, optionally
/// filtered by `label`. Uses the latest `AssignedEvent.createdAt` (falling
/// back to `createdAt`, then `updatedAt`) so unrelated comments on an old
/// assigned issue never make it look newly assigned.
#[cfg(test)]
pub fn parse_assigned(json: &str, owner: &str, label: &str) -> Result<Vec<TriggerEvent>, String> {
    parse_assigned_page(json, owner, label).map(|(events, _)| events)
}

fn parse_assigned_page(
    json: &str,
    owner: &str,
    label: &str,
) -> Result<(Vec<TriggerEvent>, Option<String>), String> {
    let data: Value = serde_json::from_str(json).map_err(|_| "gh sent an unreadable search")?;
    if let Some(error) = data
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|errors| errors.first())
    {
        return Err(format!("GitHub: {}", text(error, "message")));
    }
    let label = label.trim();
    let next_cursor = data
        .pointer("/data/search/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        .filter(|has_next| *has_next)
        .and_then(|_| data.pointer("/data/search/pageInfo/endCursor"))
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_string);
    let nodes = data
        .pointer("/data/search/nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let events = nodes
        .iter()
        .filter_map(|issue| {
            let number = issue.get("number")?.as_i64()?;
            let repo = issue.pointer("/repository/nameWithOwner")?.as_str()?;
            if !label.is_empty() {
                let matched = issue
                    .pointer("/labels/nodes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|l| text(l, "name").trim().eq_ignore_ascii_case(label));
                if !matched {
                    return None;
                }
            }
            let author = login(issue, "author");
            let assigned_at = issue
                .pointer("/timelineItems/nodes/0")
                .and_then(|node| ms(node, "createdAt"));
            Some(TriggerEvent {
                key: format!("github:assigned:{}#{number}", repo.to_ascii_lowercase()),
                kind: TriggerKind::GitHubAssigned,
                url: text(issue, "url"),
                title: format!("{repo}#{number}: {}", text(issue, "title")),
                body: text(issue, "body"),
                by_owner: author.eq_ignore_ascii_case(owner),
                author,
                at: assigned_at
                    .or_else(|| ms(issue, "createdAt"))
                    .or_else(|| ms(issue, "updatedAt")),
            })
        })
        .collect();
    Ok((events, next_cursor))
}

/// `GET repos/{repo}/issues/comments`: those that say `@handle`.
pub fn parse_comments(
    json: &str,
    repo: &str,
    handle: &str,
    owner: &str,
) -> Result<Vec<TriggerEvent>, String> {
    let rows: Value = serde_json::from_str(json).map_err(|_| "gh sent unreadable comments")?;
    Ok(rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|comment| {
            let body = text(comment, "body");
            if !mentions(&body, handle) {
                return None;
            }
            let id = comment.get("id")?.as_i64()?;
            let number = text(comment, "issue_url")
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string();
            let author = login(comment, "user");
            Some(TriggerEvent {
                key: format!("github:comment:{id}"),
                kind: TriggerKind::GitHubMention,
                url: text(comment, "html_url"),
                title: format!("Comment on {repo}#{number}"),
                body,
                by_owner: author.eq_ignore_ascii_case(owner),
                author,
                at: ms(comment, "created_at"),
            })
        })
        .collect())
}

/// `GET repos/{repo}/issues` (issues and pull requests): those whose text
/// says `@handle`, and those labelled `bot:<handle>`, whose labeler is
/// still to be found (`labeler`).
pub fn parse_issues(
    json: &str,
    repo: &str,
    handle: &str,
    owner: &str,
) -> Result<(Vec<TriggerEvent>, Vec<TriggerEvent>), String> {
    let rows: Value = serde_json::from_str(json).map_err(|_| "gh sent unreadable issues")?;
    let label = ask_label(handle);
    let (mut asked, mut labelled) = (Vec::new(), Vec::new());
    for issue in rows.as_array().into_iter().flatten() {
        let Some(number) = issue.get("number").and_then(Value::as_i64) else {
            continue;
        };
        let repo_key = repo.to_ascii_lowercase();
        let title = format!("{repo}#{number}: {}", text(issue, "title"));
        let body = text(issue, "body");
        let author = login(issue, "user");
        let event = |key: String| TriggerEvent {
            key,
            kind: TriggerKind::GitHubMention,
            url: text(issue, "html_url"),
            title: title.clone(),
            body: body.clone(),
            author: author.clone(),
            by_owner: author.eq_ignore_ascii_case(owner),
            at: ms(issue, "created_at"),
        };
        if mentions(&body, handle) || mentions(&text(issue, "title"), handle) {
            asked.push(event(format!("github:issue:{repo_key}#{number}")));
        }
        let has_label = issue
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|l| text(l, "name").eq_ignore_ascii_case(&label));
        if has_label {
            // Unknown until the trail says who added it.
            let mut event = event(format!("github:label:{repo_key}#{number}:{label}"));
            event.author = String::new();
            event.by_owner = false;
            event.at = None;
            labelled.push(event);
        }
    }
    Ok((asked, labelled))
}

/// `GET repos/{repo}/issues/{n}/events`: who last added `label`, and when.
pub fn labeler(json: &str, label: &str) -> Option<(String, Option<i64>)> {
    let rows: Value = serde_json::from_str(json).ok()?;
    rows.as_array()?
        .iter()
        .rev()
        .find(|row| {
            text(row, "event") == "labeled"
                && row
                    .get("label")
                    .is_some_and(|l| text(l, "name").eq_ignore_ascii_case(label))
        })
        .map(|row| (login(row, "actor"), ms(row, "created_at")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opened_prs_name_their_authors() {
        let json = r#"[
            {"number":7,"title":"Fix login","url":"https://github.com/acme/shop/pull/7","body":"b","author":{"login":"Me"},"createdAt":"2026-11-29T01:00:00Z"},
            {"number":8,"title":"Spam","url":"u","body":"","author":{"login":"mallory"},"createdAt":"2026-11-29T02:00:00Z"},
            {"title":"no number"}
        ]"#;
        let prs = parse_prs(json, "Acme/Shop", "me").unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].key, "github:pr:acme/shop#7");
        assert_eq!(prs[0].title, "Acme/Shop#7: Fix login");
        assert!(prs[0].by_owner && !prs[1].by_owner);
        assert_eq!(prs[0].at, Some(1_795_914_000_000));
        assert!(parse_prs("nope", "a/b", "me").is_err());
    }

    #[test]
    fn failing_checks_are_one_event_per_head() {
        let json = r#"{"data":{"search":{"nodes":[
            {"number":3,"title":"Add cart","url":"https://github.com/acme/shop/pull/3","headRefOid":"abcdef1234",
             "repository":{"nameWithOwner":"acme/shop"},
             "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE","contexts":{"nodes":[
                {"__typename":"CheckRun","name":"test","conclusion":"FAILURE","detailsUrl":"https://ci/1"},
                {"__typename":"CheckRun","name":"lint","conclusion":"SUCCESS","detailsUrl":"https://ci/2"},
                {"__typename":"StatusContext","context":"deploy","state":"ERROR","targetUrl":"https://ci/3"}
             ]}}}}]}},
            {"number":4,"title":"Green","url":"u","headRefOid":"x","repository":{"nameWithOwner":"acme/shop"},
             "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}},
            {"number":5,"title":"No checks","url":"u","headRefOid":"y","repository":{"nameWithOwner":"acme/shop"},
             "commits":{"nodes":[{"commit":{"statusCheckRollup":null}}]}}
        ]}}}"#;
        let failing = parse_failing(json, "me").unwrap();
        assert_eq!(failing.len(), 1);
        assert_eq!(failing[0].key, "github:checks:acme/shop#3@abcdef1234");
        assert!(failing[0].by_owner);
        assert!(failing[0].body.contains("- test (failure): https://ci/1"));
        assert!(failing[0].body.contains("- deploy (error)"));
        assert!(!failing[0].body.contains("lint"));
        let error = r#"{"errors":[{"message":"Bad credentials"}]}"#;
        assert_eq!(
            parse_failing(error, "me").unwrap_err(),
            "GitHub: Bad credentials"
        );
    }

    #[test]
    fn comments_count_only_when_they_ask_the_bot() {
        let json = r#"[
            {"id":11,"html_url":"https://github.com/acme/shop/issues/2#issuecomment-11","body":"@scout please triage","user":{"login":"alice"},"issue_url":"https://api.github.com/repos/acme/shop/issues/2","created_at":"2026-11-29T01:00:00Z"},
            {"id":12,"html_url":"h","body":"thanks @scouting","user":{"login":"alice"},"issue_url":"i/2"}
        ]"#;
        let found = parse_comments(json, "acme/shop", "scout", "me").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "github:comment:11");
        assert_eq!(found[0].title, "Comment on acme/shop#2");
        assert_eq!(
            (found[0].author.as_str(), found[0].by_owner),
            ("alice", false)
        );
    }

    #[test]
    fn a_label_asks_as_whoever_added_it() {
        let json = r#"[
            {"number":9,"title":"Crash","html_url":"https://github.com/acme/shop/issues/9","body":"see logs","user":{"login":"stranger"},"labels":[{"name":"Bot:Scout"}],"created_at":"2026-11-29T01:00:00Z"},
            {"number":10,"title":"Q","html_url":"h","body":"@scout what is this?","user":{"login":"me"},"labels":[]}
        ]"#;
        let (asked, labelled) = parse_issues(json, "acme/shop", "scout", "me").unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].key, "github:issue:acme/shop#10");
        assert!(asked[0].by_owner);
        assert_eq!(labelled[0].key, "github:label:acme/shop#9:bot:scout");
        assert!(labelled[0].author.is_empty());
        let trail = r#"[
            {"event":"labeled","label":{"name":"bot:scout"},"actor":{"login":"old"},"created_at":"2026-11-01T00:00:00Z"},
            {"event":"unlabeled","label":{"name":"bot:scout"},"actor":{"login":"old"}},
            {"event":"labeled","label":{"name":"bug"},"actor":{"login":"x"}},
            {"event":"labeled","label":{"name":"bot:scout"},"actor":{"login":"Me"},"created_at":"2026-11-29T02:00:00Z"}
        ]"#;
        assert_eq!(
            labeler(trail, "bot:scout"),
            Some(("Me".to_string(), Some(1_795_917_600_000)))
        );
        assert_eq!(labeler("[]", "bot:scout"), None);
    }

    #[test]
    fn assigned_issues_parse_with_optional_label_filter() {
        let json = r#"{"data":{"search":{"pageInfo":{"hasNextPage":true,"endCursor":"cur-2"},"nodes":[
            {"number":15,"title":"Fix crash","url":"https://github.com/acme/shop/issues/15","body":"stack trace",
             "author":{"login":"alice"},"repository":{"nameWithOwner":"acme/shop"},
             "createdAt":"2026-11-01T01:00:00Z","updatedAt":"2026-11-29T05:00:00Z",
             "timelineItems":{"nodes":[{"createdAt":"2026-11-29T03:00:00Z"}]},
             "labels":{"nodes":[{"name":"bug"},{"name":"urgent"}]}},
            {"number":16,"title":"Docs","url":"https://github.com/acme/docs/issues/16","body":"",
             "author":{"login":"Me"},"repository":{"nameWithOwner":"acme/docs"},
             "createdAt":"2026-11-28T04:00:00Z","updatedAt":"2026-11-29T04:00:00Z",
             "timelineItems":{"nodes":[]},"labels":{"nodes":[]}}
        ]}}}"#;
        let (all, cursor) = parse_assigned_page(json, "me", "").unwrap();
        assert_eq!(cursor.as_deref(), Some("cur-2"));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].key, "github:assigned:acme/shop#15");
        assert_eq!(all[0].title, "acme/shop#15: Fix crash");
        assert!(!all[0].by_owner && all[1].by_owner);
        // Uses AssignedEvent.createdAt rather than updatedAt (later comment).
        assert_eq!(all[0].at, Some(1_795_921_200_000));
        // Falls back to createdAt when no AssignedEvent exists.
        assert_eq!(all[1].at, Some(1_795_838_400_000));
        let bugs = parse_assigned(json, "me", "BUG").unwrap();
        assert_eq!(bugs.len(), 1);
        assert_eq!(bugs[0].key, "github:assigned:acme/shop#15");
        let none = parse_assigned(json, "me", "feature").unwrap();
        assert!(none.is_empty());
    }
}
