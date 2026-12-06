//! GitHub through the `gh` CLI, as MonoCode's Inbox reads it
//! (`src-tauri/src/fs.rs` `git_github_*`): the CLI's status, a working
//! copy's repositories, open issues and pull requests, and one item's body.
//!
//! Every call runs `gh` and blocks; use the background executor.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::work_items::Provider;
pub use crate::work_items::{Comment, Commit, Details, Kind, Label, Thread, WorkItem};
use crate::work_items::{PrStatus, Review};

/// The `gh --json` fields listed for each kind.
fn list_fields(kind: Kind) -> &'static str {
    match kind {
        Kind::Issue => "number,title,url,state,stateReason,createdAt,updatedAt,labels,assignees",
        // The checks and review, so rows show them without a load each.
        Kind::Pr => {
            "number,title,url,state,createdAt,updatedAt,labels,assignees,isDraft,headRefName,statusCheckRollup,reviewDecision"
        }
    }
}

/// MonoCode's default page of a project's items.
const ITEM_LIMIT: &str = "40";
/// Where `gh` lives when the app starts from Finder without a shell PATH.
const GH_DIRS: [&str; 3] = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];

/// Whether `gh` is there and signed in to github.com.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    SignedOut,
    Ready,
}

fn gh_path() -> Option<PathBuf> {
    let from_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>());
    from_path
        .chain(GH_DIRS.iter().map(PathBuf::from))
        .map(|dir| dir.join("gh"))
        .find(|candidate| candidate.is_file())
}

/// MonoCode `gh_run`: stdout, or the CLI's own error text. Runs as the
/// account the project in `cwd` uses (`github_accounts`).
pub(crate) fn gh(cwd: &Path, args: &[&str]) -> Result<String, String> {
    gh_inner(cwd, args, None)
}

/// Like `gh`, but feeds `stdin` bytes to the CLI (works on both local and
/// `remote://` projects without needing a shared temp file).
pub(crate) fn gh_with_stdin(cwd: &Path, args: &[&str], stdin: &[u8]) -> Result<String, String> {
    gh_inner(cwd, args, Some(stdin))
}

fn gh_inner(cwd: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String, String> {
    // A project on a machine uses the host's own `gh` sign-in (MonoCode's
    // host runs `gh` there too); BenCode's accounts are this computer's.
    if crate::remote::route(cwd).is_some() {
        let mut cmd = crate::remote::exec::Cmd::gh(cwd.as_os_str()).args(args);
        if let Some(bytes) = stdin {
            cmd = cmd.stdin(bytes.to_vec());
        }
        let output = cmd.output().map_err(|err| err.to_string())?;
        return gh_result(&output, args);
    }
    let token = crate::github_accounts::token_for(cwd);
    run_gh_inner(cwd, args, token.as_deref(), stdin)
}

/// `gh` as the account `token` belongs to, or as its active account.
pub(crate) fn run_gh(cwd: &Path, args: &[&str], token: Option<&str>) -> Result<String, String> {
    run_gh_inner(cwd, args, token, None)
}

fn run_gh_inner(
    cwd: &Path,
    args: &[&str],
    token: Option<&str>,
    stdin: Option<&[u8]>,
) -> Result<String, String> {
    use std::io::Write as _;
    use std::process::Stdio;
    let program = gh_path().ok_or_else(|| "GitHub CLI (`gh`) is not installed.".to_string())?;
    let mut command = bencode_core::platform::command(program);
    if let Some(token) = token {
        command.env("GH_TOKEN", token);
    }
    command
        .current_dir(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_PAGER", "cat")
        .env("GIT_PAGER", "cat");
    let output = if let Some(bytes) = stdin {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| err.to_string())?;
        let owned = bytes.to_vec();
        let mut pipe = child
            .stdin
            .take()
            .ok_or_else(|| "could not write to gh stdin".to_string())?;
        let writer = std::thread::spawn(move || pipe.write_all(&owned));
        let output = child.wait_with_output().map_err(|err| err.to_string())?;
        match writer.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::BrokenPipe => {}
            Ok(Err(err)) => return Err(err.to_string()),
            Err(_) => return Err("gh stdin writer panicked".into()),
        }
        output
    } else {
        command.output().map_err(|err| err.to_string())?
    };
    gh_result(&output, args)
}

/// stdout when `gh` succeeded, else its own error text.
fn gh_result(output: &std::process::Output, args: &[&str]) -> Result<String, String> {
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("gh {} failed", args.join(" "))
    })
}

/// MonoCode `git_github_status`.
pub fn status() -> Status {
    let Some(program) = gh_path() else {
        return Status::NotInstalled;
    };
    let signed_in = bencode_core::platform::command(program)
        .args(["auth", "status", "--active", "--hostname", "github.com"])
        .env("GH_PROMPT_DISABLED", "1")
        .output()
        .is_ok_and(|out| out.status.success());
    if signed_in {
        Status::Ready
    } else {
        Status::SignedOut
    }
}

/// MonoCode `git_github_repositories`: the working copy's repository and,
/// for a fork, its parent.
pub fn repositories(cwd: &Path) -> Result<Vec<String>, String> {
    parse_repositories(&gh(
        cwd,
        &["repo", "view", "--json", "nameWithOwner,parent"],
    )?)
}

fn parse_repositories(json: &str) -> Result<Vec<String>, String> {
    #[derive(Deserialize)]
    struct Owner {
        login: String,
    }
    #[derive(Deserialize)]
    struct Parent {
        name: String,
        owner: Owner,
    }
    #[derive(Deserialize)]
    struct View {
        #[serde(rename = "nameWithOwner")]
        name_with_owner: String,
        #[serde(default)]
        parent: Option<Parent>,
    }
    let view: View = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let mut repos = vec![view.name_with_owner];
    if let Some(parent) = view.parent {
        let parent = format!("{}/{}", parent.owner.login, parent.name);
        if !repos[0].eq_ignore_ascii_case(&parent) {
            repos.push(parent);
        }
    }
    Ok(repos)
}

/// MonoCode `git_github_work_items` for open items.
pub fn work_items(
    cwd: &Path,
    repo: &str,
    kind: Kind,
    assigned_to_me: bool,
) -> Result<Vec<WorkItem>, String> {
    let mut args = vec![
        kind.arg(),
        "list",
        "--state",
        "open",
        "--limit",
        ITEM_LIMIT,
        "--repo",
        repo,
        "--json",
        list_fields(kind),
    ];
    if assigned_to_me {
        args.extend(["--assignee", "@me"]);
    }
    let json = gh(cwd, &args)?;
    parse_work_items(&json, kind, repo, &cwd.to_string_lossy())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemRow {
    number: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    state_reason: Option<String>,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    labels: Vec<Label>,
    #[serde(default)]
    assignees: Vec<Login>,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    head_ref_name: String,
    #[serde(default)]
    status_check_rollup: Option<Vec<RollupRow>>,
    #[serde(default)]
    review_decision: Option<String>,
}

/// A check of `statusCheckRollup`: a check run (`status`, `conclusion`)
/// or a commit status (`state`).
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RollupRow {
    #[serde(rename = "__typename")]
    typename: String,
    status: String,
    conclusion: Option<String>,
    state: String,
}

/// The listed checks counted, and the review decision.
fn pr_status(rollup: &[RollupRow], decision: Option<&str>) -> PrStatus {
    let mut status = PrStatus {
        review: Review::from_decision(decision.unwrap_or("")),
        ..Default::default()
    };
    for row in rollup {
        let state = if row.typename.eq_ignore_ascii_case("StatusContext") {
            CheckState::from_conclusion(&row.state)
        } else {
            CheckState::from_run(&row.status, row.conclusion.as_deref().unwrap_or(""))
        };
        let count = match state {
            CheckState::Pass => &mut status.passed,
            // GitHub's rollup counts a cancelled run as failing.
            CheckState::Fail | CheckState::Cancel => &mut status.failed,
            CheckState::Pending => &mut status.running,
            CheckState::Skipping | CheckState::Unknown => continue,
        };
        *count = count.saturating_add(1);
    }
    status
}

#[derive(Deserialize)]
struct Login {
    #[serde(default)]
    login: String,
}

fn parse_work_items(
    json: &str,
    kind: Kind,
    repo: &str,
    project: &str,
) -> Result<Vec<WorkItem>, String> {
    if json.trim().is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<ItemRow> = serde_json::from_str(json).map_err(|err| err.to_string())?;
    Ok(rows
        .into_iter()
        .map(|row| WorkItem {
            pr_status: match kind {
                Kind::Pr => pr_status(
                    row.status_check_rollup.as_deref().unwrap_or_default(),
                    row.review_decision.as_deref(),
                ),
                Kind::Issue => PrStatus::default(),
            },
            provider: Provider::GitHub,
            kind,
            identifier: format!("#{}", row.number),
            closed: !row.state.eq_ignore_ascii_case("OPEN"),
            number: row.number,
            title: row.title,
            url: row.url,
            state: row.state,
            state_reason: row.state_reason.unwrap_or_default(),
            created_at: row.created_at,
            updated_at: row.updated_at,
            labels: row.labels,
            assignees: row.assignees.into_iter().map(|a| a.login).collect(),
            draft: row.is_draft,
            head_ref: row.head_ref_name,
            repo: repo.to_string(),
            project: project.to_string(),
            ..Default::default()
        })
        .collect())
}

/// MonoCode `git_github_work_item_details`.
pub fn details(cwd: &Path, repo: &str, kind: Kind, number: i64) -> Result<Details, String> {
    let fields = match kind {
        Kind::Pr => "body,author,baseRefName,headRefName,reviewDecision,reviewRequests",
        Kind::Issue => "body,author",
    };
    let number = number.to_string();
    let json = gh(
        cwd,
        &[
            kind.arg(),
            "view",
            &number,
            "--repo",
            repo,
            "--json",
            fields,
        ],
    )?;
    parse_details(&json, repo)
}

fn parse_details(json: &str, repo: &str) -> Result<Details, String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ReviewRequest {
        login: String,
        slug: String,
        name: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        #[serde(default)]
        body: String,
        #[serde(default)]
        author: Option<Login>,
        #[serde(default)]
        base_ref_name: String,
        #[serde(default)]
        head_ref_name: String,
        #[serde(default)]
        review_decision: Option<String>,
        #[serde(default)]
        review_requests: Option<Vec<ReviewRequest>>,
    }
    let row: Row = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let owner = split_repo(repo).ok().map(|(owner, _)| owner);
    let mut reviewers = Vec::new();
    for req in row.review_requests.unwrap_or_default() {
        let login = req.login.trim();
        let slug = req.slug.trim();
        let name = req.name.trim();
        let handle = if !login.is_empty() {
            login.to_string()
        } else if !slug.is_empty() {
            match owner {
                Some(owner) if !slug.contains('/') => format!("{owner}/{slug}"),
                _ => slug.to_string(),
            }
        } else if !name.is_empty() {
            name.to_string()
        } else {
            continue;
        };
        if !reviewers
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&handle))
        {
            reviewers.push(handle);
        }
    }
    Ok(Details {
        body: row.body,
        author: row.author.map(|a| a.login).unwrap_or_default(),
        base_ref: row.base_ref_name,
        head_ref: row.head_ref_name,
        review_decision: row.review_decision.unwrap_or_default(),
        reviewers,
        backlog: None,
    })
}

/// MonoCode `repositoriesByPath`: a project's repositories rarely change,
/// so the Inbox's poll asks `gh` once per project per run.
fn cached_repositories(project: &str) -> Result<Vec<String>, String> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let cached = cache
        .lock()
        .map_err(|err| err.to_string())?
        .get(project)
        .cloned();
    if let Some(repos) = cached {
        return Ok(repos);
    }
    let repos = repositories(Path::new(project))?;
    cache
        .lock()
        .map_err(|err| err.to_string())?
        .insert(project.to_string(), repos.clone());
    Ok(repos)
}

/// What one fetch of the Inbox found, and why projects were left out.
#[derive(Clone, Debug, Default)]
pub struct InboxList {
    pub items: Vec<WorkItem>,
    pub errors: Vec<String>,
}

/// MonoCode `fetchInboxItems` for GitHub: every project's repositories
/// (each once), their open issues and pull requests, newest first.
pub fn inbox(projects: &[String], assigned_to_me: bool) -> InboxList {
    let mut list = InboxList::default();
    let mut repos: Vec<(String, String)> = Vec::new();
    for project in projects {
        match cached_repositories(project) {
            Ok(found) => {
                for repo in found {
                    if !repos.iter().any(|(r, _)| r.eq_ignore_ascii_case(&repo)) {
                        repos.push((repo, project.clone()));
                    }
                }
            }
            Err(err) => log::debug!("inbox: {project} has no GitHub repository: {err}"),
        }
    }
    for (repo, project) in &repos {
        for kind in [Kind::Issue, Kind::Pr] {
            match work_items(Path::new(project), repo, kind, assigned_to_me) {
                Ok(items) => list.items.extend(items),
                Err(err) => {
                    log::warn!("inbox: could not list {repo}: {err}");
                    list.errors.push(format!("{repo}: {err}"));
                }
            }
        }
    }
    list.items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    list.errors.dedup();
    list
}

/// The login `gh` runs as in project `cwd`, asked once per project per
/// run: the Inbox's "assigned to you" and one notifications ask per
/// account.
pub fn viewer_login(cwd: &Path) -> Result<String, String> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, String>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let cached = (cache.lock().map_err(|err| err.to_string())?)
        .get(cwd)
        .cloned();
    if let Some(login) = cached {
        return Ok(login);
    }
    let login = gh(cwd, &["api", "user", "--jq", ".login"])?;
    if login.is_empty() {
        return Err("gh named no user".into());
    }
    (cache.lock().map_err(|err| err.to_string())?).insert(cwd.to_path_buf(), login.clone());
    Ok(login)
}

/// The latest page of the threads the account of project `cwd`
/// participates in, read or not, with the response's headers (GitHub's
/// `X-Poll-Interval`). Reads only: nothing is marked read.
pub fn notifications(cwd: &Path) -> Result<(String, String), String> {
    let out = gh(
        cwd,
        &[
            "api",
            "-i",
            "notifications?participating=true&all=true&per_page=50",
        ],
    )?;
    let (headers, body) = crate::work_items::attention::split_response(&out);
    Ok((headers.to_string(), body.to_string()))
}

// ---------------------------------------------------------------------------
// One item's conversation (MonoCode `git_github_work_item_thread`).
// ---------------------------------------------------------------------------

const ISSUE_THREAD_QUERY: &str = r#"
query InboxIssueThread($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    issue(number: $number) {
      comments(last: 40) {
        totalCount
        nodes { id author { login } body createdAt url isMinimized }
      }
    }
  }
}
"#;

const PR_THREAD_QUERY: &str = r#"
query InboxPullRequestThread($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      commits(last: 40) {
        totalCount
        nodes { commit { oid messageHeadline committedDate url author { name user { login } } } }
      }
      comments(last: 40) {
        totalCount
        nodes { id author { login } body createdAt url isMinimized }
      }
      reviews(last: 40) {
        totalCount
        nodes { id author { login } body state submittedAt url }
      }
      reviewThreads(last: 20) {
        totalCount
        nodes {
          id
          isResolved
          path
          comments(first: 8) {
            totalCount
            nodes { id author { login } body createdAt url path line originalLine isMinimized }
          }
        }
      }
    }
  }
}
"#;

const REVIEW_REPLY_MUTATION: &str = r#"
mutation InboxReviewReply($threadId: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: {
    pullRequestReviewThreadId: $threadId
    body: $body
  }) {
    comment { url }
  }
}
"#;

/// Whether `repo` is an `owner/name` safe to put on argv or in a prompt.
pub(crate) fn valid_repo(repo: &str) -> bool {
    split_repo(repo).is_ok()
}

fn split_repo(repo: &str) -> Result<(&str, &str), String> {
    let (owner, name) = repo
        .trim()
        .split_once('/')
        .ok_or_else(|| format!("Invalid GitHub repository: {repo}"))?;
    let valid = |part: &str| {
        !part.is_empty()
            && !matches!(part, "." | "..")
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    if valid(owner) && valid(name) {
        Ok((owner, name))
    } else {
        Err(format!("Invalid GitHub repository: {repo}"))
    }
}

pub fn thread(cwd: &Path, repo: &str, kind: Kind, number: i64) -> Result<Thread, String> {
    let (owner, name) = split_repo(repo)?;
    let query = match kind {
        Kind::Pr => PR_THREAD_QUERY,
        Kind::Issue => ISSUE_THREAD_QUERY,
    };
    let args = thread_args(query, owner, name, number);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let json = gh(cwd, &args)?;
    parse_thread(&json, kind)
}

/// `gh api graphql` argv: `-f` sends strings as typed, `-F` would turn a
/// repository named `2048` into a number.
fn thread_args(query: &str, owner: &str, name: &str, number: i64) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={query}"),
        "-f".into(),
        format!("owner={owner}"),
        "-f".into(),
        format!("name={name}"),
        "-F".into(),
        format!("number={number}"),
    ]
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Nodes<T> {
    #[serde(rename = "totalCount")]
    total_count: i64,
    nodes: Vec<T>,
}

impl<T> Nodes<T> {
    fn truncated(&self) -> bool {
        (self.nodes.len() as i64) < self.total_count
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct GqlComment {
    id: String,
    author: Option<Login>,
    body: String,
    created_at: String,
    url: String,
    path: String,
    line: Option<i64>,
    original_line: Option<i64>,
    is_minimized: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct GqlReview {
    id: String,
    author: Option<Login>,
    body: String,
    state: String,
    submitted_at: Option<String>,
    url: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct GqlReviewThread {
    id: String,
    is_resolved: bool,
    path: String,
    comments: Nodes<GqlComment>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GqlCommitAuthor {
    name: String,
    user: Option<Login>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct GqlCommit {
    oid: String,
    message_headline: String,
    committed_date: String,
    url: String,
    author: Option<GqlCommitAuthor>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GqlCommitNode {
    commit: GqlCommit,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct GqlPull {
    commits: Nodes<GqlCommitNode>,
    comments: Nodes<GqlComment>,
    reviews: Nodes<GqlReview>,
    review_threads: Nodes<GqlReviewThread>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GqlIssue {
    comments: Nodes<GqlComment>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct GqlRepository {
    issue: Option<GqlIssue>,
    pull_request: Option<GqlPull>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GqlData {
    repository: Option<GqlRepository>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GqlError {
    message: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GqlEnvelope {
    data: Option<GqlData>,
    errors: Vec<GqlError>,
}

fn login(author: Option<Login>) -> String {
    author
        .map(|a| a.login)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// MonoCode `github_mapped_comment`: minimized comments are left out.
fn map_comment(comment: GqlComment, kind: &str, path: &str, resolved: bool) -> Option<Comment> {
    if comment.is_minimized {
        return None;
    }
    let author = login(comment.author);
    let created_at = comment.created_at.trim().to_string();
    let id = match comment.id.trim() {
        "" => format!("{kind}:{author}:{created_at}"),
        id => id.to_string(),
    };
    Some(Comment {
        id,
        kind: kind.to_string(),
        author,
        body: comment.body,
        created_at,
        url: comment.url,
        state: String::new(),
        path: match comment.path.trim() {
            "" => path.trim().to_string(),
            own => own.to_string(),
        },
        line: comment.line.or(comment.original_line),
        resolved,
        thread_id: String::new(),
        replies: Vec::new(),
    })
}

/// MonoCode `github_review_comment`: pending and empty "commented"
/// reviews are left out.
fn map_review(review: GqlReview) -> Option<Comment> {
    let state = review.state.trim().to_uppercase();
    if state.is_empty()
        || state == "PENDING"
        || (state == "COMMENTED" && review.body.trim().is_empty())
    {
        return None;
    }
    let created_at = review.submitted_at.unwrap_or_default().trim().to_string();
    if created_at.is_empty() {
        return None;
    }
    let author = login(review.author);
    Some(Comment {
        id: match review.id.trim() {
            "" => format!("review:{author}:{created_at}"),
            id => id.to_string(),
        },
        kind: "review".into(),
        author,
        body: review.body,
        created_at,
        url: review.url,
        state,
        ..Comment::default()
    })
}

fn map_review_thread(thread: GqlReviewThread) -> Option<Comment> {
    let thread_id = thread.id.trim().to_string();
    let (path, resolved) = (thread.path, thread.is_resolved);
    let mut mapped = thread
        .comments
        .nodes
        .into_iter()
        .filter_map(|c| map_comment(c, "review_comment", &path, resolved))
        .map(|mut c| {
            c.thread_id = thread_id.clone();
            c
        });
    let mut first = mapped.next()?;
    first.replies = mapped.collect();
    Some(first)
}

fn parse_thread(json: &str, kind: Kind) -> Result<Thread, String> {
    let envelope: GqlEnvelope = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let error = envelope
        .errors
        .iter()
        .map(|e| e.message.trim())
        .find(|m| !m.is_empty())
        .map(str::to_string);
    let repository = envelope.data.and_then(|d| d.repository).ok_or_else(|| {
        error
            .clone()
            .unwrap_or_else(|| "GitHub item not found".into())
    })?;
    let mut thread = Thread::default();
    match kind {
        Kind::Pr => {
            let pull = repository
                .pull_request
                .ok_or_else(|| error.unwrap_or_else(|| "GitHub pull request not found".into()))?;
            thread.truncated = pull.commits.truncated()
                || pull.comments.truncated()
                || pull.reviews.truncated()
                || pull.review_threads.truncated();
            thread.commits = pull
                .commits
                .nodes
                .into_iter()
                .map(|n| n.commit)
                .filter(|c| !c.oid.trim().is_empty() && !c.committed_date.trim().is_empty())
                .map(|c| Commit {
                    author: c
                        .author
                        .map(|a| {
                            a.user
                                .map(|u| u.login)
                                .filter(|l| !l.trim().is_empty())
                                .unwrap_or(a.name)
                        })
                        .unwrap_or_default(),
                    oid: c.oid,
                    headline: c.message_headline,
                    committed_at: c.committed_date,
                    url: c.url,
                })
                .collect();
            thread.comments.extend(
                pull.comments
                    .nodes
                    .into_iter()
                    .filter_map(|c| map_comment(c, "comment", "", false)),
            );
            thread
                .comments
                .extend(pull.reviews.nodes.into_iter().filter_map(map_review));
            thread.comments.extend(
                pull.review_threads
                    .nodes
                    .into_iter()
                    .filter_map(map_review_thread),
            );
        }
        Kind::Issue => {
            let issue = repository
                .issue
                .ok_or_else(|| error.unwrap_or_else(|| "GitHub issue not found".into()))?;
            thread.truncated = issue.comments.truncated();
            thread.comments.extend(
                issue
                    .comments
                    .nodes
                    .into_iter()
                    .filter_map(|c| map_comment(c, "comment", "", false)),
            );
        }
    }
    thread.comments.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(thread)
}

/// MonoCode `valid_github_node_id`.
fn valid_node_id(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty()
        && id.len() < 256
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '='))
}

/// MonoCode `git_github_work_item_comment`: a new comment, or with
/// `reply_thread` a reply in that review thread. Returns its URL (may be
/// empty when GitHub does not print one).
pub fn post_comment(
    cwd: &Path,
    repo: &str,
    kind: Kind,
    number: i64,
    body: &str,
    reply_thread: Option<&str>,
) -> Result<String, String> {
    let args = comment_args(repo, kind, number, body, reply_thread)?;
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    gh_with_stdin(cwd, &refs, body.trim().as_bytes())
}

/// `gh`'s arguments for a comment whose body comes on stdin: a file here
/// would not exist where a machine's `gh` runs.
fn comment_args(
    repo: &str,
    kind: Kind,
    number: i64,
    body: &str,
    reply_thread: Option<&str>,
) -> Result<Vec<String>, String> {
    if body.trim().is_empty() {
        return Err("Comment cannot be empty".into());
    }
    split_repo(repo)?;
    if let Some(thread) = reply_thread.map(str::trim).filter(|t| !t.is_empty()) {
        if !valid_node_id(thread) {
            return Err("Invalid review thread".into());
        }
        return Ok(vec![
            "api".into(),
            "graphql".into(),
            "-f".into(),
            format!("query={REVIEW_REPLY_MUTATION}"),
            "-f".into(),
            format!("threadId={thread}"),
            "-F".into(),
            "body=@-".into(),
        ]);
    }
    Ok(vec![
        kind.arg().into(),
        "comment".into(),
        number.to_string(),
        "--repo".into(),
        repo.into(),
        "--body-file".into(),
        "-".into(),
    ])
}

// ---------------------------------------------------------------------------
// Pull request checks (MonoCode `git_github_pr_checks`, `_check_details`).
// ---------------------------------------------------------------------------

/// MonoCode `GithubPrCheckState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CheckState {
    Fail,
    Pending,
    Cancel,
    Unknown,
    Pass,
    Skipping,
}

impl CheckState {
    /// MonoCode `CHECK_STATES` order.
    pub const ORDER: [Self; 6] = [
        Self::Fail,
        Self::Pending,
        Self::Cancel,
        Self::Unknown,
        Self::Pass,
        Self::Skipping,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "passed",
            Self::Fail => "failed",
            Self::Pending => "running",
            Self::Skipping => "skipped",
            Self::Cancel => "cancelled",
            Self::Unknown => "unknown",
        }
    }

    /// MonoCode `github_check_conclusion_state`.
    fn from_conclusion(value: &str) -> Self {
        match value.trim().to_ascii_uppercase().as_str() {
            "SUCCESS" => Self::Pass,
            "FAILURE" | "ERROR" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => Self::Fail,
            "QUEUED" | "IN_PROGRESS" | "PENDING" | "WAITING" | "REQUESTED" => Self::Pending,
            "NEUTRAL" | "SKIPPED" => Self::Skipping,
            "CANCELLED" => Self::Cancel,
            _ => Self::Unknown,
        }
    }

    /// MonoCode `github_check_state`: an unfinished run reports its status.
    fn from_run(status: &str, conclusion: &str) -> Self {
        match status.trim().to_ascii_uppercase().as_str() {
            "QUEUED" | "IN_PROGRESS" | "PENDING" | "WAITING" | "REQUESTED" => Self::Pending,
            "COMPLETED" | "" => Self::from_conclusion(conclusion),
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub workflow: String,
    pub state: CheckState,
    pub url: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checks {
    pub head_oid: String,
    pub checks: Vec<Check>,
}

pub fn pr_checks(cwd: &Path, repo: &str, number: i64) -> Result<Checks, String> {
    split_repo(repo)?;
    let number = number.to_string();
    let json = gh(
        cwd,
        &[
            "pr",
            "view",
            &number,
            "--repo",
            repo,
            "--json",
            "headRefOid,statusCheckRollup",
        ],
    )?;
    parse_checks(&json)
}

/// MonoCode `git_github_pr_diff`: the pull request's patch as GitHub
/// gives it, three lines of context around each change.
pub fn pr_diff(cwd: &Path, repo: &str, number: i64) -> Result<String, String> {
    split_repo(repo)?;
    let number = number.to_string();
    gh(
        cwd,
        &["pr", "diff", &number, "--repo", repo, "--color", "never"],
    )
}

fn parse_checks(json: &str) -> Result<Checks, String> {
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct CheckRow {
        #[serde(rename = "__typename")]
        typename: String,
        name: String,
        context: String,
        status: String,
        conclusion: Option<String>,
        state: String,
        workflow_name: String,
        details_url: Option<String>,
        target_url: Option<String>,
        created_at: Option<String>,
        started_at: Option<String>,
        completed_at: Option<String>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Row {
        head_ref_oid: String,
        status_check_rollup: Option<Vec<CheckRow>>,
    }
    let row: Row = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let head_oid = row.head_ref_oid.trim().to_string();
    if head_oid.is_empty() {
        return Err("Pull request is missing head commit".into());
    }
    let url = |u: Option<String>| {
        u.map(|u| u.trim().to_string())
            .filter(|u| crate::browser::is_web_url(u))
    };
    let checks = row
        .status_check_rollup
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let status_context = if r.typename.is_empty() {
                !r.context.is_empty()
            } else {
                r.typename.eq_ignore_ascii_case("StatusContext")
            };
            if status_context {
                Check {
                    name: r.context,
                    workflow: String::new(),
                    state: CheckState::from_conclusion(&r.state),
                    url: url(r.target_url),
                    started_at: r.created_at,
                    completed_at: None,
                }
            } else {
                Check {
                    state: CheckState::from_run(&r.status, r.conclusion.as_deref().unwrap_or("")),
                    name: r.name,
                    workflow: r.workflow_name,
                    url: url(r.details_url),
                    started_at: r.started_at,
                    completed_at: r.completed_at,
                }
            }
        })
        .collect();
    Ok(Checks { head_oid, checks })
}

/// MonoCode `githubActionsJobId`: the Actions job a check URL points at.
pub fn actions_job_id(url: &str, repo: &str) -> Option<String> {
    let path = url.strip_prefix("https://github.com/")?;
    let prefix = format!("{}/", repo.to_lowercase());
    if !path.to_lowercase().starts_with(&prefix) {
        return None;
    }
    let rest: Vec<&str> = path[prefix.len()..]
        .trim_end_matches('/')
        .split('/')
        .collect();
    let id = match rest.as_slice() {
        ["actions", "runs", run, "job", id] | ["runs", run, "jobs", id]
            if run.bytes().all(|b| b.is_ascii_digit()) =>
        {
            *id
        }
        _ => return None,
    };
    (!id.is_empty() && !id.starts_with('0') && id.bytes().all(|b| b.is_ascii_digit()))
        .then(|| id.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub name: String,
    pub state: CheckState,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Annotation {
    #[serde(default)]
    pub path: String,
    #[serde(default, rename = "start_line")]
    pub line: u64,
    #[serde(default)]
    pub message: String,
    #[serde(default, rename = "annotation_level")]
    pub level: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckDetails {
    pub steps: Vec<Step>,
    pub annotations: Vec<Annotation>,
    pub notice: Option<String>,
}

/// MonoCode `github_check_details_with`: an Actions job's steps and its
/// check run's annotations.
pub fn check_details(cwd: &Path, repo: &str, job_id: &str) -> Result<CheckDetails, String> {
    let (owner, name) = split_repo(repo)?;
    if job_id.is_empty() || !job_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid GitHub repository or job ID".into());
    }
    #[derive(Deserialize)]
    struct JobStep {
        name: String,
        status: String,
        conclusion: Option<String>,
        started_at: Option<String>,
        completed_at: Option<String>,
    }
    #[derive(Deserialize)]
    struct Job {
        id: u64,
        #[serde(default)]
        steps: Vec<JobStep>,
        check_run_url: Option<String>,
    }
    let prefix = format!("repos/{owner}/{name}");
    let api = |endpoint: &str| gh(cwd, &["api", "--hostname", "github.com", endpoint]);
    let job: Job = serde_json::from_str(&api(&format!("{prefix}/actions/jobs/{job_id}"))?)
        .map_err(|err| err.to_string())?;
    if job.id.to_string() != job_id {
        return Err("GitHub returned a different job".into());
    }
    let mut details = CheckDetails {
        steps: job
            .steps
            .into_iter()
            .map(|s| Step {
                state: CheckState::from_run(&s.status, s.conclusion.as_deref().unwrap_or("")),
                name: s.name,
                started_at: s.started_at,
                completed_at: s.completed_at,
            })
            .collect(),
        ..CheckDetails::default()
    };
    let check_prefix = format!("https://api.github.com/{prefix}/check-runs/");
    let check_id = job
        .check_run_url
        .as_deref()
        .and_then(|u| u.strip_prefix(&check_prefix))
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    match check_id {
        Some(id) => {
            let annotations = api(&format!(
                "{prefix}/check-runs/{id}/annotations?per_page=100"
            ))
            .and_then(|json| {
                serde_json::from_str::<Vec<Annotation>>(&json).map_err(|err| err.to_string())
            });
            match annotations {
                Ok(annotations) => {
                    if annotations.len() == 100 {
                        details.notice = Some(
                            "Showing the first 100 annotations. View the full log on GitHub for more."
                                .into(),
                        );
                    }
                    details.annotations = annotations;
                }
                Err(_) => {
                    details.notice = Some(
                        "Could not load error annotations. View the full log on GitHub.".into(),
                    )
                }
            }
        }
        None => {
            details.notice =
                Some("Error annotations are unavailable. View the full log on GitHub.".into())
        }
    }
    Ok(details)
}

// ---------------------------------------------------------------------------
// Pull request actions (MonoCode `git_github_pr_action`).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrAction {
    Merge,
    Squash,
    Rebase,
    Draft,
    Ready,
    Close,
    Reopen,
}

impl PrAction {
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Merge => &["merge", "--merge"],
            Self::Squash => &["merge", "--squash"],
            Self::Rebase => &["merge", "--rebase"],
            Self::Draft => &["ready", "--undo"],
            Self::Ready => &["ready"],
            Self::Close => &["close"],
            Self::Reopen => &["reopen"],
        }
    }

    pub fn is_merge(self) -> bool {
        matches!(self, Self::Merge | Self::Squash | Self::Rebase)
    }
}

/// One item by number (MonoCode `git_github_work_item`).
pub fn work_item(cwd: &Path, repo: &str, kind: Kind, number: i64) -> Result<WorkItem, String> {
    split_repo(repo)?;
    let number_arg = number.to_string();
    let json = gh(
        cwd,
        &[
            kind.arg(),
            "view",
            &number_arg,
            "--repo",
            repo,
            "--json",
            list_fields(kind),
        ],
    )?;
    parse_work_items(&format!("[{json}]"), kind, repo, &cwd.to_string_lossy())?
        .into_iter()
        .next()
        .ok_or_else(|| "GitHub did not return the item".to_string())
}

/// Runs `action` on pull request `number`, then reads it back.
pub fn pr_action(
    cwd: &Path,
    repo: &str,
    number: i64,
    action: PrAction,
) -> Result<WorkItem, String> {
    split_repo(repo)?;
    let number_arg = number.to_string();
    let (verb, flags) = action
        .args()
        .split_first()
        .expect("every action has a verb");
    let mut args = vec!["pr", verb, &number_arg, "--repo", repo];
    args.extend_from_slice(flags);
    gh(cwd, &args)?;
    work_item(cwd, repo, Kind::Pr, number)
}

// ---------------------------------------------------------------------------
// Repository field options, metadata edits and pull request reviews.
// ---------------------------------------------------------------------------

const REPO_OPTIONS_QUERY: &str = r#"
query InboxRepoOptions($owner: String!, $name: String!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    assignableUsers(first: 100) {
      nodes { login name }
    }
    labels(first: 100) {
      nodes { name color }
    }
  }
}
"#;

/// A collaborator who can be assigned to issues or requested to review PRs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoUser {
    pub login: String,
    pub name: String,
}

/// What a repository's issues and pull requests can be set to: the signed-in
/// viewer, assignable collaborators, and repository labels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoOptions {
    pub me: String,
    pub users: Vec<RepoUser>,
    pub labels: Vec<Label>,
}

/// Lists assignable users, labels and the viewer for `repo` in one GraphQL call.
pub fn repo_options(cwd: &Path, repo: &str) -> Result<RepoOptions, String> {
    let (owner, name) = split_repo(repo)?;
    let query = format!("query={REPO_OPTIONS_QUERY}");
    let owner_arg = format!("owner={owner}");
    let name_arg = format!("name={name}");
    let json = gh(
        cwd,
        &[
            "api", "graphql", "-f", &query, "-f", &owner_arg, "-f", &name_arg,
        ],
    )?;
    parse_repo_options(&json)
}

fn parse_repo_options(json: &str) -> Result<RepoOptions, String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct GqlUser {
        login: String,
        name: Option<String>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct UserNodes {
        nodes: Vec<Option<GqlUser>>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct LabelNodes {
        nodes: Vec<Option<Label>>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Repo {
        assignable_users: UserNodes,
        labels: LabelNodes,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Data {
        viewer: Option<Login>,
        repository: Option<Repo>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Envelope {
        data: Option<Data>,
        errors: Vec<GqlError>,
    }
    let envelope: Envelope = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let error = envelope
        .errors
        .iter()
        .map(|e| e.message.trim())
        .find(|m| !m.is_empty())
        .map(str::to_string);
    let data = envelope.data.ok_or_else(|| {
        error
            .clone()
            .unwrap_or_else(|| "GitHub returned no data".into())
    })?;
    let repo = data
        .repository
        .ok_or_else(|| error.unwrap_or_else(|| "GitHub repository not found".into()))?;
    let me = login(data.viewer);
    let mut users: Vec<RepoUser> = Vec::new();
    for user in repo.assignable_users.nodes.into_iter().flatten() {
        let login = user.login.trim().to_string();
        if login.is_empty()
            || users
                .iter()
                .any(|existing| existing.login.eq_ignore_ascii_case(&login))
        {
            continue;
        }
        let name = user.name.unwrap_or_default().trim().to_string();
        users.push(RepoUser { login, name });
    }
    users.sort_by_key(|u| u.login.to_lowercase());

    let mut labels: Vec<Label> = Vec::new();
    for mut label in repo.labels.nodes.into_iter().flatten() {
        label.name = label.name.trim().to_string();
        label.color = label.color.trim().to_string();
        if label.name.is_empty()
            || labels
                .iter()
                .any(|existing| existing.name.eq_ignore_ascii_case(&label.name))
        {
            continue;
        }
        labels.push(label);
    }
    labels.sort_by_key(|l| l.name.to_lowercase());

    Ok(RepoOptions { me, users, labels })
}

/// An edit to a GitHub issue or pull request's metadata fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemChange {
    Assignees {
        add: Vec<String>,
        remove: Vec<String>,
    },
    Labels {
        add: Vec<String>,
        remove: Vec<String>,
    },
    Reviewers {
        add: Vec<String>,
        remove: Vec<String>,
    },
}

impl ItemChange {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Assignees { add, remove }
            | Self::Labels { add, remove }
            | Self::Reviewers { add, remove } => add.is_empty() && remove.is_empty(),
        }
    }
}

/// Computes `(add, remove)` from `current` to `next`, matching case-insensitively.
pub fn diff_values(current: &[String], next: &[String]) -> (Vec<String>, Vec<String>) {
    let add = next
        .iter()
        .filter(|val| !val.trim().is_empty())
        .filter(|val| !current.iter().any(|cur| cur.eq_ignore_ascii_case(val)))
        .cloned()
        .collect();
    let remove = current
        .iter()
        .filter(|val| !val.trim().is_empty())
        .filter(|val| !next.iter().any(|nxt| nxt.eq_ignore_ascii_case(val)))
        .cloned()
        .collect();
    (add, remove)
}

fn edit_item_args(
    kind: Kind,
    repo: &str,
    number: i64,
    change: &ItemChange,
) -> Result<Vec<String>, String> {
    split_repo(repo)?;
    let (add_flag, remove_flag, add, remove) = match change {
        ItemChange::Assignees { add, remove } => {
            ("--add-assignee", "--remove-assignee", add, remove)
        }
        ItemChange::Labels { add, remove } => ("--add-label", "--remove-label", add, remove),
        ItemChange::Reviewers { add, remove } => {
            if kind != Kind::Pr {
                return Err("Only pull requests have reviewers.".into());
            }
            ("--add-reviewer", "--remove-reviewer", add, remove)
        }
    };
    let mut args = vec![
        kind.arg().to_string(),
        "edit".to_string(),
        number.to_string(),
        "--repo".to_string(),
        repo.to_string(),
    ];
    for val in add {
        let val = val.trim();
        if !val.is_empty() {
            args.push(format!("{add_flag}={val}"));
        }
    }
    for val in remove {
        let val = val.trim();
        if !val.is_empty() {
            args.push(format!("{remove_flag}={val}"));
        }
    }
    Ok(args)
}

/// What a change that went through reads back: the list item and its
/// details, or why they could not be read. Either way the change stands.
pub type ReadBack = Result<(WorkItem, Details), String>;

/// Item `number` and its details, read again so every view stays fresh.
fn read_back(cwd: &Path, repo: &str, kind: Kind, number: i64) -> ReadBack {
    let item = work_item(cwd, repo, kind, number)?;
    let detail = details(cwd, repo, kind, number)?;
    Ok((item, detail))
}

/// Applies `change` to issue or pull request `number`, then reads it back.
/// `Err` only when the change itself failed: one that went through stays
/// made though it cannot be read back, so it is neither undone nor retried.
pub fn edit_item(
    cwd: &Path,
    repo: &str,
    kind: Kind,
    number: i64,
    change: &ItemChange,
) -> Result<ReadBack, String> {
    if !change.is_empty() {
        let args = edit_item_args(kind, repo, number, change)?;
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        gh(cwd, &refs)?;
    }
    Ok(read_back(cwd, repo, kind, number))
}

/// A pull request review verdict (`gh pr review`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewAction {
    Approve,
    RequestChanges,
    Comment,
}

impl ReviewAction {
    pub fn key(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::RequestChanges => "request-changes",
            Self::Comment => "comment",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "approve" => Some(Self::Approve),
            "request-changes" => Some(Self::RequestChanges),
            "comment" => Some(Self::Comment),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Approve => "Approve",
            Self::RequestChanges => "Request changes",
            Self::Comment => "Comment",
        }
    }

    pub fn needs_body(self) -> bool {
        matches!(self, Self::RequestChanges | Self::Comment)
    }

    fn flag(self) -> &'static str {
        match self {
            Self::Approve => "--approve",
            Self::RequestChanges => "--request-changes",
            Self::Comment => "--comment",
        }
    }
}

fn review_args(
    repo: &str,
    number: i64,
    action: ReviewAction,
    body: &str,
) -> Result<Vec<String>, String> {
    split_repo(repo)?;
    let trimmed = body.trim();
    if action.needs_body() && trimmed.is_empty() {
        return Err(match action {
            ReviewAction::RequestChanges => {
                "Explain the requested changes before submitting.".into()
            }
            ReviewAction::Comment => "Review comment cannot be empty.".into(),
            ReviewAction::Approve => unreachable!(),
        });
    }
    let mut args = vec![
        "pr".to_string(),
        "review".to_string(),
        number.to_string(),
        "--repo".to_string(),
        repo.to_string(),
        action.flag().to_string(),
    ];
    if !trimmed.is_empty() {
        args.push("--body-file".to_string());
        args.push("-".to_string());
    }
    Ok(args)
}

/// Submits a review on pull request `number`, then reads it back. `Err`
/// only when the review was not submitted: sending one that was would post
/// it twice.
pub fn submit_review(
    cwd: &Path,
    repo: &str,
    number: i64,
    action: ReviewAction,
    body: &str,
) -> Result<ReadBack, String> {
    let args = review_args(repo, number, action, body)?;
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let trimmed = body.trim();
    if trimmed.is_empty() {
        gh(cwd, &refs)?;
    } else {
        gh_with_stdin(cwd, &refs, trimmed.as_bytes())?;
    }
    Ok(read_back(cwd, repo, Kind::Pr, number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_variables_keep_strings_as_strings() {
        let args = thread_args("q", "2048", "true", 7);
        let pair = |flag: &str, value: &str| args.windows(2).any(|w| w[0] == flag && w[1] == value);
        assert!(pair("-f", "owner=2048"));
        assert!(pair("-f", "name=true"));
        assert!(pair("-F", "number=7"));
    }

    #[test]
    fn repositories_include_a_forks_parent_once() {
        let json = r#"{"nameWithOwner":"me/app","parent":{"name":"app","owner":{"login":"org"}}}"#;
        assert_eq!(parse_repositories(json).unwrap(), ["me/app", "org/app"]);
        let json = r#"{"nameWithOwner":"org/app","parent":null}"#;
        assert_eq!(parse_repositories(json).unwrap(), ["org/app"]);
    }

    #[test]
    fn work_items_parse_gh_list_output() {
        let json = r#"[{"number":7,"title":"Fix login","url":"https://github.com/o/r/pull/7",
            "state":"OPEN","createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-02T00:00:00Z",
            "labels":[{"name":"bug","color":"d73a4a","id":"x"}],
            "assignees":[{"login":"ben"}],"isDraft":true,"headRefName":"feature/proj-7"}]"#;
        let items = parse_work_items(json, Kind::Pr, "o/r", "/p").unwrap();
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!((item.number, item.draft, item.kind), (7, true, Kind::Pr));
        assert_eq!(item.labels[0].name, "bug");
        assert_eq!(item.assignees, ["ben"]);
        assert_eq!(item.head_ref, "feature/proj-7");
        assert_eq!(item.key(), "o/r:pr:7");
        assert!(
            parse_work_items("", Kind::Issue, "o/r", "/p")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn listed_pull_requests_carry_their_checks_and_review() {
        let json = r#"[{"number":9,"state":"OPEN","reviewDecision":"CHANGES_REQUESTED",
            "statusCheckRollup":[
              {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE"},
              {"__typename":"CheckRun","name":"lint","status":"COMPLETED","conclusion":"SUCCESS"},
              {"__typename":"CheckRun","name":"e2e","status":"IN_PROGRESS","conclusion":""},
              {"__typename":"CheckRun","name":"docs","status":"COMPLETED","conclusion":"SKIPPED"},
              {"__typename":"StatusContext","context":"ci/circle","state":"SUCCESS"},
              {"__typename":"StatusContext","context":"deploy","state":"PENDING"}]}]"#;
        let item = &parse_work_items(json, Kind::Pr, "o/r", "/p").unwrap()[0];
        let status = item.pr_status;
        assert_eq!((status.passed, status.failed, status.running), (2, 1, 2));
        assert_eq!(status.review, Review::ChangesRequested);

        // No checks and no decision (null, as `gh` gives them): nothing.
        let json = r#"[{"number":3,"state":"OPEN","statusCheckRollup":null,"reviewDecision":""}]"#;
        let item = &parse_work_items(json, Kind::Pr, "o/r", "/p").unwrap()[0];
        assert_eq!(item.pr_status, PrStatus::default());
        assert_eq!(item.pr_status.checks_mark(), None);
    }

    #[test]
    fn details_tolerate_missing_fields() {
        let details = parse_details(r#"{"body":"Steps","author":{"login":"ann"}}"#, "o/r").unwrap();
        assert_eq!(
            (details.body.as_str(), details.author.as_str()),
            ("Steps", "ann")
        );
        assert_eq!(details.review_decision, "");
        assert!(details.reviewers.is_empty());
    }

    #[test]
    fn details_parse_user_and_team_review_requests() {
        let json = r#"{
            "body": "Fix",
            "author": {"login": "ann"},
            "reviewDecision": "REVIEW_REQUIRED",
            "reviewRequests": [
                {"__typename": "User", "login": "bob"},
                {"__typename": "User", "login": "BOB"},
                {"__typename": "Team", "slug": "frontend", "name": "Frontend"},
                {"__typename": "Team", "slug": "other/sec", "name": "Security"}
            ]
        }"#;
        let details = parse_details(json, "acme/app").unwrap();
        assert_eq!(details.review_decision, "REVIEW_REQUIRED");
        assert_eq!(details.reviewers, ["bob", "acme/frontend", "other/sec"]);
    }

    #[test]
    fn repo_options_parse_and_sort_users_and_labels() {
        let json = r#"{"data":{
            "viewer":{"login":"ben"},
            "repository":{
                "assignableUsers":{"nodes":[
                    {"login":"zoe","name":"Zoe"},
                    null,
                    {"login":"Ann","name":null},
                    {"login":"ann","name":"Duplicate"}
                ]},
                "labels":{"nodes":[
                    {"name":"enhancement","color":"a2eeef"},
                    {"name":"Bug","color":"d73a4a"},
                    {"name":"bug","color":"000000"}
                ]}
            }
        }}"#;
        let options = parse_repo_options(json).unwrap();
        assert_eq!(options.me, "ben");
        assert_eq!(
            options.users,
            vec![
                RepoUser {
                    login: "Ann".into(),
                    name: String::new()
                },
                RepoUser {
                    login: "zoe".into(),
                    name: "Zoe".into()
                },
            ]
        );
        assert_eq!(
            options.labels,
            vec![
                Label {
                    name: "Bug".into(),
                    color: "d73a4a".into()
                },
                Label {
                    name: "enhancement".into(),
                    color: "a2eeef".into()
                },
            ]
        );
    }

    #[test]
    fn edit_and_review_args_validate_and_escape() {
        let (add, remove) = diff_values(
            &["Alice".into(), "bob".into()],
            &["alice".into(), "cat".into()],
        );
        assert_eq!(add, vec!["cat"]);
        assert_eq!(remove, vec!["bob"]);

        let args = edit_item_args(
            Kind::Pr,
            "o/r",
            42,
            &ItemChange::Labels {
                add: vec!["-weird".into()],
                remove: vec!["old".into()],
            },
        )
        .unwrap();
        assert_eq!(
            args,
            [
                "pr",
                "edit",
                "42",
                "--repo",
                "o/r",
                "--add-label=-weird",
                "--remove-label=old"
            ]
        );
        assert!(
            edit_item_args(
                Kind::Issue,
                "o/r",
                1,
                &ItemChange::Reviewers {
                    add: vec!["bob".into()],
                    remove: vec![]
                }
            )
            .is_err()
        );

        assert_eq!(
            review_args("o/r", 9, ReviewAction::Approve, "").unwrap(),
            ["pr", "review", "9", "--repo", "o/r", "--approve"]
        );
        assert_eq!(
            review_args("o/r", 9, ReviewAction::RequestChanges, "Please fix").unwrap(),
            [
                "pr",
                "review",
                "9",
                "--repo",
                "o/r",
                "--request-changes",
                "--body-file",
                "-"
            ]
        );
        assert!(review_args("o/r", 9, ReviewAction::RequestChanges, "   ").is_err());
        assert!(review_args("o/r", 9, ReviewAction::Comment, "").is_err());

        let comment = comment_args("o/r", Kind::Issue, 7, "hi", None).unwrap();
        assert_eq!(
            comment,
            ["issue", "comment", "7", "--repo", "o/r", "--body-file", "-"]
        );
        let reply = comment_args("o/r", Kind::Pr, 7, "hi", Some("PRRT_1")).unwrap();
        assert_eq!(reply[reply.len() - 2..], ["-F", "body=@-"]);
        assert!(comment_args("o/r", Kind::Pr, 7, "  ", None).is_err());
        assert!(comment_args("o/r", Kind::Pr, 7, "hi", Some("bad id")).is_err());
    }

    #[test]
    fn pr_thread_merges_comments_reviews_and_threads() {
        let json = r#"{"data":{"repository":{"pullRequest":{
            "commits":{"totalCount":1,"nodes":[{"commit":{"oid":"abc","messageHeadline":"Fix",
                "committedDate":"2026-01-01T00:00:00Z","url":"u","author":{"name":"Maya","user":{"login":"maya"}}}}]},
            "comments":{"totalCount":3,"nodes":[
                {"id":"c1","author":{"login":"ann"},"body":"hi","createdAt":"2026-01-02T00:00:00Z","url":"u1","isMinimized":false},
                {"id":"c2","author":{"login":"spam"},"body":"x","createdAt":"2026-01-01T00:00:00Z","url":"u2","isMinimized":true}]},
            "reviews":{"totalCount":2,"nodes":[
                {"id":"r1","author":{"login":"bob"},"body":"","state":"APPROVED","submittedAt":"2026-01-03T00:00:00Z","url":"u3"},
                {"id":"r2","author":{"login":"bob"},"body":"","state":"COMMENTED","submittedAt":"2026-01-03T00:00:00Z","url":"u4"}]},
            "reviewThreads":{"totalCount":1,"nodes":[{"id":"T1","isResolved":true,"path":"src/a.rs",
                "comments":{"totalCount":2,"nodes":[
                    {"id":"t1","author":{"login":"cat"},"body":"nit","createdAt":"2026-01-01T12:00:00Z","url":"u5","line":4,"isMinimized":false},
                    {"id":"t2","author":{"login":"ann"},"body":"done","createdAt":"2026-01-01T13:00:00Z","url":"u6","isMinimized":false}]}}]}
        }}}}"#;
        let thread = parse_thread(json, Kind::Pr).unwrap();
        assert!(thread.truncated, "3 comments reported, 2 returned");
        assert_eq!(thread.commits[0].author, "maya");
        let ids: Vec<_> = thread.comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            ["t1", "c1", "r1"],
            "minimized and empty reviews dropped, oldest first"
        );
        let review_thread = &thread.comments[0];
        assert_eq!(
            (review_thread.path.as_str(), review_thread.line),
            ("src/a.rs", Some(4))
        );
        assert!(review_thread.resolved);
        assert_eq!(review_thread.replies[0].thread_id, "T1");
        assert_eq!(thread.comments[2].state, "APPROVED");
    }

    #[test]
    fn graphql_errors_surface() {
        let json = r#"{"data":{"repository":null},"errors":[{"message":"Could not resolve"}]}"#;
        assert_eq!(
            parse_thread(json, Kind::Issue).unwrap_err(),
            "Could not resolve"
        );
    }

    #[test]
    fn checks_map_runs_and_status_contexts() {
        let json = r#"{"headRefOid":"abc","statusCheckRollup":[
            {"__typename":"CheckRun","name":"test","workflowName":"CI","status":"COMPLETED","conclusion":"FAILURE",
             "detailsUrl":"https://github.com/o/r/actions/runs/1/job/22"},
            {"__typename":"CheckRun","name":"lint","status":"IN_PROGRESS","conclusion":"SUCCESS"},
            {"__typename":"StatusContext","context":"deploy","state":"SUCCESS","targetUrl":""}]}"#;
        let checks = parse_checks(json).unwrap();
        let states: Vec<_> = checks.checks.iter().map(|c| c.state).collect();
        assert_eq!(
            states,
            [CheckState::Fail, CheckState::Pending, CheckState::Pass]
        );
        assert_eq!(checks.checks[2].url, None);
        assert!(parse_checks(r#"{"headRefOid":""}"#).is_err());
    }

    #[test]
    fn job_ids_come_from_actions_urls_of_the_repo() {
        let url = "https://github.com/O/R/actions/runs/123/job/456";
        assert_eq!(actions_job_id(url, "o/r").as_deref(), Some("456"));
        assert_eq!(
            actions_job_id("https://github.com/o/r/runs/1/jobs/9/", "o/r").as_deref(),
            Some("9")
        );
        assert_eq!(actions_job_id(url, "x/y"), None);
        assert_eq!(
            actions_job_id("https://ci.example.com/o/r/actions/runs/1/job/2", "o/r"),
            None
        );
    }

    #[test]
    fn repos_and_node_ids_are_validated() {
        assert!(split_repo("o/r").is_ok());
        assert!(split_repo("o/../r").is_err());
        assert!(split_repo("noslash").is_err());
        assert!(valid_node_id("PRRT_kwDOabc="));
        assert!(!valid_node_id("a b"));
    }
}
