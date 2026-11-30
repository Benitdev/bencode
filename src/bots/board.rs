//! A Bot's board: the work it splits a request into, one task per
//! session, kept in its folder's `board.json`. BenCode's own (MonoCode has
//! none). A task is a title and the prompt its session will get; once
//! started it is linked to that session, and where it sits (To do,
//! Running, Review, Done) follows from the session's state, except Done,
//! which someone decides: the Bot after reviewing its result, or the user.
//! A task may be held by a decision gate (`board.gate`): a question for
//! the user, which keeps it from starting until someone resolves it.
//!
//! A task may wait on others (`dependsOn`): until they are all done it is
//! Blocked, then Ready, and one marked `autoStart` starts on its own with
//! the options kept on it. Starting a task in Review again is a retry: a
//! new session, the earlier ones kept in `previousSessions`.
//!
//! Every change is made over the version read (`update_board`); fields
//! this version does not model round-trip, and a file written before
//! dependencies reads as tasks without any.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::files::{self, BOARD_FILE, SaveError};
use crate::app::bot_sessions::LaunchedState;

/// Open tasks a board holds at most.
pub const OPEN_MAX: usize = 50;
/// Finished tasks kept, newest first; older ones drop off.
pub const DONE_KEPT: usize = 30;
pub const TITLE_MAX: usize = 200;
/// A task's prompt is a brief; the whole file stays under 256 KB.
pub const PROMPT_MAX: usize = 8_000;
/// Tasks one task may wait on.
pub const DEPENDS_MAX: usize = 20;
/// Earlier sessions a retried task remembers, newest kept.
pub const PREVIOUS_KEPT: usize = 10;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    /// What its session is told; the title when empty.
    #[serde(default)]
    pub prompt: String,
    /// The project it works in, by path.
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// When it was marked done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<i64>,
    #[serde(default)]
    pub created_at: i64,
    /// The decision it waits on, or the last one made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<Gate>,
    /// The tasks that must be done before it starts, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// Started on its own once the last task it depends on is marked done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_start: bool,
    /// `board.start`'s options for a start the bot does not call itself
    /// (autoStart, the Board tab's Start).
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub start_options: Map<String, Value>,
    /// The sessions its earlier runs had, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_sessions: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A decision a task waits on: a question, maybe with choices, until
/// answered by the Bot or the user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gate {
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// `bot` or `user`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<i64>,
}

impl Task {
    /// The prompt its session starts with.
    pub fn brief(&self) -> &str {
        if self.prompt.trim().is_empty() {
            &self.title
        } else {
            &self.prompt
        }
    }

    /// The decision it still waits on.
    pub fn open_gate(&self) -> Option<&Gate> {
        self.gate.as_ref().filter(|gate| gate.answer.is_none())
    }
}

/// The board's columns, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    Todo,
    Running,
    Review,
    Done,
}

impl Column {
    pub const ALL: [Column; 4] = [Column::Todo, Column::Running, Column::Review, Column::Done];

    pub fn id(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Running => "running",
            Self::Review => "review",
            Self::Done => "done",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Todo => "To do",
            Self::Running => "Running",
            Self::Review => "Review",
            Self::Done => "Done",
        }
    }
}

/// Where a task sits, from its session's state (`None` when the session
/// is not loaded or was deleted: its work stopped, so it waits for review).
pub fn column(task: &Task, state: Option<LaunchedState>) -> Column {
    if task.done_at.is_some() {
        return Column::Done;
    }
    if task.session_id.is_none() {
        return Column::Todo;
    }
    match state {
        Some(LaunchedState::Working | LaunchedState::Input) => Column::Running,
        Some(LaunchedState::Draft) => Column::Todo,
        Some(LaunchedState::Failed | LaunchedState::Stopped | LaunchedState::Done) | None => {
            Column::Review
        }
    }
}

/// Whether a task that has not started may: Blocked while a task it
/// depends on is not done (those tasks, in its order), else Ready.
#[derive(Clone, Debug, PartialEq)]
pub enum Readiness<'a> {
    Ready,
    Blocked(Vec<&'a Task>),
}

impl Readiness<'_> {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Blocked(_) => "blocked",
        }
    }
}

/// `task`'s readiness among `tasks`. A dependency no longer on the board
/// (removed, or done and dropped off) holds nothing up.
pub fn readiness<'a>(task: &Task, tasks: &'a [Task]) -> Readiness<'a> {
    let blockers: Vec<&Task> = task
        .depends_on
        .iter()
        .filter_map(|id| tasks.iter().find(|t| &t.id == id))
        .filter(|t| t.done_at.is_none())
        .collect();
    if blockers.is_empty() {
        Readiness::Ready
    } else {
        Readiness::Blocked(blockers)
    }
}

/// How `depends_on` would lead back to `task` through what the board's
/// tasks already wait on (`a → b → a`), if it would: such a task could
/// never start.
pub fn cycle(tasks: &[Task], task: &str, depends_on: &[String]) -> Option<Vec<String>> {
    // Depth first; a task explored once without finding `task` is not
    // explored again, so a diamond costs no more than a chain.
    fn walk<'a>(
        tasks: &'a [Task],
        from: &'a str,
        to: &str,
        path: &mut Vec<&'a str>,
        seen: &mut std::collections::HashSet<&'a str>,
    ) -> bool {
        path.push(from);
        if from == to {
            return true;
        }
        if seen.insert(from)
            && let Some(next) = tasks.iter().find(|t| t.id == from)
            && next
                .depends_on
                .iter()
                .any(|id| walk(tasks, id, to, path, seen))
        {
            return true;
        }
        path.pop();
        false
    }
    let mut seen = std::collections::HashSet::new();
    depends_on.iter().find_map(|dep| {
        let mut path = vec![task];
        walk(tasks, dep, task, &mut path, &mut seen)
            .then(|| path.into_iter().map(String::from).collect())
    })
}

/// `depends_on` as asked for `task`, checked against the board: each once,
/// on the board, not itself, and no cycle.
fn checked_depends(
    tasks: &[Task],
    task: &str,
    depends_on: &[String],
) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for id in depends_on {
        if id == task {
            return Err("A task cannot depend on itself".into());
        }
        if !tasks.iter().any(|t| &t.id == id) {
            return Err(format!("No task with id {id} to depend on; run board.list"));
        }
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    if out.len() > DEPENDS_MAX {
        return Err(format!("A task depends on at most {DEPENDS_MAX} others"));
    }
    if let Some(path) = cycle(tasks, task, &out) {
        return Err(format!(
            "dependsOn would make a cycle ({}); a task in it could never start",
            path.join(" → ")
        ));
    }
    Ok(out)
}

/// The tasks to start on their own after `before` became `after`: marked
/// autoStart, not started, Ready now with no open gate, and held before
/// only by what was let go in between: tasks it depends on that were
/// marked done, or its gate, resolved. An open gate holds it whatever its
/// dependencies; resolving it starts a task that is Ready by then.
pub fn newly_ready<'a>(before: &[Task], after: &'a [Task]) -> Vec<&'a Task> {
    after
        .iter()
        .filter(|t| t.auto_start && t.session_id.is_none() && t.done_at.is_none())
        .filter(|t| t.open_gate().is_none() && readiness(t, after) == Readiness::Ready)
        .filter(|t| {
            let Some(was) = before.iter().find(|b| b.id == t.id) else {
                return false;
            };
            match readiness(was, before) {
                // A blocker removed rather than done starts nothing.
                Readiness::Blocked(blockers) => blockers.iter().all(|blocker| {
                    after
                        .iter()
                        .any(|a| a.id == blocker.id && a.done_at.is_some())
                }),
                Readiness::Ready => was.open_gate().is_some(),
            }
        })
        .collect()
}

/// A board task as a session's completion report names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRef {
    pub id: String,
    pub title: String,
    /// The session of the run this one retries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<String>,
}

/// `board.json` as written; a malformed task is left out.
pub fn parse_board(text: &str) -> Vec<Task> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    list.into_iter()
        .filter_map(|raw| serde_json::from_value::<Task>(raw).ok())
        .filter(|task| !task.id.is_empty() && !task.title.trim().is_empty())
        .collect()
}

pub fn serialize_board(tasks: &[Task]) -> String {
    match serde_json::to_string_pretty(tasks) {
        Ok(text) => format!("{text}\n"),
        Err(err) => {
            log::error!("board did not serialize: {err}");
            "[]\n".to_string()
        }
    }
}

pub fn load_board(dir: &Path) -> Result<Vec<Task>, String> {
    let (text, _) = files::read(dir, BOARD_FILE).map_err(|err| format!("{err:#}"))?;
    Ok(parse_board(text.as_deref().unwrap_or("")))
}

/// `board.json` changed over the version read, again from the top when
/// another change landed in between.
pub fn update_board<T>(
    dir: &Path,
    change: impl Fn(Vec<Task>) -> Result<(Vec<Task>, T), String>,
) -> Result<T, String> {
    for attempt in 0.. {
        let (text, hash) = files::read(dir, BOARD_FILE).map_err(|err| format!("{err:#}"))?;
        let (tasks, result) = change(parse_board(text.as_deref().unwrap_or("")))?;
        match files::save(dir, BOARD_FILE, &serialize_board(&tasks), Some(&hash)) {
            Ok(_) => return Ok(result),
            Err(SaveError::Conflict) if attempt < 2 => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    unreachable!("the loop returns")
}

/// A change to the board, checked against the app before it reaches the
/// file.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Add {
        id: String,
        title: String,
        prompt: String,
        project: String,
        session_id: Option<String>,
        depends_on: Vec<String>,
        auto_start: bool,
        start_options: Map<String, Value>,
    },
    Update {
        id: String,
        title: Option<String>,
        prompt: Option<String>,
        done: Option<bool>,
        depends_on: Option<Vec<String>>,
        auto_start: Option<bool>,
        start_options: Option<Map<String, Value>>,
    },
    /// The session started for it; one it had before is kept as an
    /// earlier run.
    Link {
        id: String,
        session_id: String,
    },
    Remove {
        id: String,
    },
    /// Held until a decision is made.
    Gate {
        id: String,
        question: String,
        options: Vec<String>,
    },
    ResolveGate {
        id: String,
        answer: String,
        by: &'static str,
    },
}

/// `edit` applied to `tasks`: the board after it, and the task it touched
/// (`None` once removed).
pub fn apply(
    mut tasks: Vec<Task>,
    edit: &Edit,
    now: i64,
) -> Result<(Vec<Task>, Option<Task>), String> {
    let find = |tasks: &[Task], id: &str| {
        tasks
            .iter()
            .position(|t| t.id == id)
            .ok_or_else(|| "No task with that id; run board.list".to_string())
    };
    let touched = match edit {
        Edit::Add {
            id,
            title,
            prompt,
            project,
            session_id,
            depends_on,
            auto_start,
            start_options,
        } => {
            if let Some(known) = tasks.iter().find(|t| &t.id == id) {
                // A retry of the same call.
                return Ok((tasks.clone(), Some(known.clone())));
            }
            if let Some(session) = session_id
                && tasks
                    .iter()
                    .any(|t| t.session_id.as_ref() == Some(session) && t.done_at.is_none())
            {
                return Err("That session is already on the board".into());
            }
            if tasks.iter().filter(|t| t.done_at.is_none()).count() >= OPEN_MAX {
                return Err(format!(
                    "The board holds at most {OPEN_MAX} open tasks; finish or remove some first"
                ));
            }
            if session_id.is_some() && (!depends_on.is_empty() || *auto_start) {
                return Err(
                    "A task added with its session has started; dependsOn and autoStart are for \
                     tasks that have not"
                        .into(),
                );
            }
            let depends_on = checked_depends(&tasks, id, depends_on)?;
            tasks.push(Task {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                project: project.clone(),
                session_id: session_id.clone(),
                done_at: None,
                created_at: now,
                gate: None,
                depends_on,
                auto_start: *auto_start,
                start_options: start_options.clone(),
                previous_sessions: Vec::new(),
                extra: Map::new(),
            });
            tasks.len() - 1
        }
        Edit::Update {
            id,
            title,
            prompt,
            done,
            depends_on,
            auto_start,
            start_options,
        } => {
            let index = find(&tasks, id)?;
            let started = tasks[index].session_id.is_some();
            if started && (depends_on.is_some() || *auto_start == Some(true)) {
                return Err(
                    "This task's session has started; dependsOn and autoStart no longer apply"
                        .into(),
                );
            }
            let depends_on = match depends_on {
                Some(list) => Some(checked_depends(&tasks, id, list)?),
                None => None,
            };
            let task = &mut tasks[index];
            if let Some(list) = depends_on {
                task.depends_on = list;
            }
            if let Some(on) = auto_start {
                task.auto_start = *on;
            }
            if let Some(options) = start_options {
                task.start_options = options.clone();
            }
            if let Some(title) = title {
                task.title = title.clone();
            }
            if let Some(prompt) = prompt {
                if task.session_id.is_some() {
                    return Err(
                        "This task's session has started; follow up with sessions.send".into(),
                    );
                }
                task.prompt = prompt.clone();
            }
            match done {
                Some(true) if task.done_at.is_none() => task.done_at = Some(now),
                Some(false) => task.done_at = None,
                _ => {}
            }
            index
        }
        Edit::Link { id, session_id } => {
            let index = find(&tasks, id)?;
            let task = &mut tasks[index];
            if let Some(earlier) = task.session_id.replace(session_id.clone())
                && &earlier != session_id
            {
                task.previous_sessions.retain(|s| s != &earlier);
                task.previous_sessions.push(earlier);
                let over = task.previous_sessions.len().saturating_sub(PREVIOUS_KEPT);
                task.previous_sessions.drain(..over);
            }
            index
        }
        Edit::Remove { id } => {
            let index = find(&tasks, id)?;
            tasks.remove(index);
            // Nothing waits on a task that is gone.
            for task in &mut tasks {
                task.depends_on.retain(|dep| dep != id);
            }
            return Ok((tasks, None));
        }
        Edit::Gate {
            id,
            question,
            options,
        } => {
            let index = find(&tasks, id)?;
            let task = &mut tasks[index];
            if task.done_at.is_some() {
                return Err("That task is done; reopen it with board.update first".into());
            }
            let same = task
                .open_gate()
                .is_some_and(|gate| &gate.question == question && &gate.options == options);
            if !same {
                task.gate = Some(Gate {
                    question: question.clone(),
                    options: options.clone(),
                    created_at: now,
                    answer: None,
                    resolved_by: None,
                    resolved_at: None,
                });
            }
            index
        }
        Edit::ResolveGate { id, answer, by } => {
            let index = find(&tasks, id)?;
            let gate = tasks[index]
                .gate
                .as_mut()
                .filter(|gate| gate.answer.is_none())
                .ok_or_else(|| "That task has no open gate".to_string())?;
            gate.answer = Some(answer.clone());
            gate.resolved_by = Some((*by).to_string());
            gate.resolved_at = Some(now);
            index
        }
    };
    let task = tasks[touched].clone();
    Ok((prune_done(tasks), Some(task)))
}

/// The open tasks in their order, then the newest [`DONE_KEPT`] done ones.
fn prune_done(tasks: Vec<Task>) -> Vec<Task> {
    let (open, mut done): (Vec<Task>, Vec<Task>) =
        tasks.into_iter().partition(|t| t.done_at.is_none());
    done.sort_by_key(|t| std::cmp::Reverse(t.done_at));
    done.truncate(DONE_KEPT);
    open.into_iter().chain(done).collect()
}

/// The tasks in `column`, in the order the board shows them: open ones as
/// they were added, done ones newest first.
pub fn in_column(
    tasks: &[Task],
    want: Column,
    state: impl Fn(&str) -> Option<LaunchedState>,
) -> Vec<&Task> {
    let mut out: Vec<&Task> = tasks
        .iter()
        .filter(|t| column(t, t.session_id.as_deref().and_then(&state)) == want)
        .collect();
    if want == Column::Done {
        out.sort_by_key(|t| std::cmp::Reverse(t.done_at));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> Task {
        Task {
            id: id.into(),
            title: format!("Task {id}"),
            prompt: String::new(),
            project: "/src/app".into(),
            session_id: None,
            done_at: None,
            created_at: 1,
            gate: None,
            depends_on: Vec::new(),
            auto_start: false,
            start_options: Map::new(),
            previous_sessions: Vec::new(),
            extra: Map::new(),
        }
    }

    #[test]
    fn a_gate_holds_a_task_until_resolved() {
        let gate = |question: &str| Edit::Gate {
            id: "a".into(),
            question: question.into(),
            options: vec!["Yes".into(), "No".into()],
        };
        let (tasks, touched) = apply(vec![task("a")], &gate("Ship it?"), 5).unwrap();
        let held = touched.unwrap();
        assert_eq!(held.open_gate().unwrap().question, "Ship it?");
        // The same gate again keeps when it was set.
        let (tasks, touched) = apply(tasks, &gate("Ship it?"), 6).unwrap();
        assert_eq!(touched.unwrap().open_gate().unwrap().created_at, 5);

        let resolve = Edit::ResolveGate {
            id: "a".into(),
            answer: "Yes".into(),
            by: "user",
        };
        let (tasks, touched) = apply(tasks, &resolve, 7).unwrap();
        let task = touched.unwrap();
        assert!(task.open_gate().is_none());
        let made = task.gate.unwrap();
        assert_eq!(made.answer.as_deref(), Some("Yes"));
        assert_eq!(made.resolved_by.as_deref(), Some("user"));
        assert!(apply(tasks.clone(), &resolve, 8).is_err());
        // It round-trips through the file.
        assert_eq!(parse_board(&serialize_board(&tasks)), tasks);

        let done = task_done("b");
        let held = Edit::Gate {
            id: "b".into(),
            question: "?".into(),
            options: vec![],
        };
        assert!(apply(vec![done], &held, 9).is_err());
    }

    fn task_done(id: &str) -> Task {
        Task {
            done_at: Some(1),
            ..task(id)
        }
    }

    #[test]
    fn a_task_sits_where_its_session_is() {
        let mut t = task("a");
        assert_eq!(column(&t, None), Column::Todo);
        t.session_id = Some("s".into());
        assert_eq!(column(&t, Some(LaunchedState::Working)), Column::Running);
        assert_eq!(column(&t, Some(LaunchedState::Input)), Column::Running);
        assert_eq!(column(&t, Some(LaunchedState::Draft)), Column::Todo);
        assert_eq!(column(&t, Some(LaunchedState::Failed)), Column::Review);
        assert_eq!(column(&t, Some(LaunchedState::Done)), Column::Review);
        assert_eq!(column(&t, None), Column::Review);
        t.done_at = Some(5);
        assert_eq!(column(&t, Some(LaunchedState::Working)), Column::Done);
    }

    #[test]
    fn the_file_round_trips_what_it_does_not_model() {
        let text = r#"[{"id":"a","title":"Fix","project":"/p","color":"red"},{"id":"","title":"x","project":"/p"},{"nope":1}]"#;
        let tasks = parse_board(text);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].extra.get("color"), Some(&Value::from("red")));
        assert!(serialize_board(&tasks).contains("\"color\": \"red\""));
        assert!(parse_board("not json").is_empty());
    }

    #[test]
    fn edits() {
        let add = Edit::Add {
            id: "a".into(),
            title: "Fix".into(),
            prompt: "Fix the build".into(),
            project: "/p".into(),
            session_id: None,
            depends_on: Vec::new(),
            auto_start: false,
            start_options: Map::new(),
        };
        let (tasks, added) = apply(Vec::new(), &add, 10).unwrap();
        assert_eq!(added.unwrap().created_at, 10);
        // A retry adds nothing.
        let (tasks, _) = apply(tasks, &add, 11).unwrap();
        assert_eq!(tasks.len(), 1);

        let link = Edit::Link {
            id: "a".into(),
            session_id: "s1".into(),
        };
        let (tasks, _) = apply(tasks, &link, 12).unwrap();
        let reprompt = Edit::Update {
            id: "a".into(),
            title: None,
            prompt: Some("x".into()),
            done: None,
            depends_on: None,
            auto_start: None,
            start_options: None,
        };
        assert!(apply(tasks.clone(), &reprompt, 13).is_err());

        let done = Edit::Update {
            id: "a".into(),
            title: None,
            prompt: None,
            done: Some(true),
            depends_on: None,
            auto_start: None,
            start_options: None,
        };
        let (tasks, touched) = apply(tasks, &done, 14).unwrap();
        assert_eq!(touched.unwrap().done_at, Some(14));
        // Marked done again keeps when it was.
        let (tasks, touched) = apply(tasks, &done, 15).unwrap();
        assert_eq!(touched.unwrap().done_at, Some(14));
        let reopen = Edit::Update {
            id: "a".into(),
            title: None,
            prompt: None,
            done: Some(false),
            depends_on: None,
            auto_start: None,
            start_options: None,
        };
        let (tasks, touched) = apply(tasks, &reopen, 16).unwrap();
        assert_eq!(touched.unwrap().done_at, None);

        let (tasks, gone) = apply(tasks, &Edit::Remove { id: "a".into() }, 17).unwrap();
        assert!(tasks.is_empty() && gone.is_none());
        assert!(apply(tasks, &Edit::Remove { id: "a".into() }, 18).is_err());
    }

    #[test]
    fn a_session_goes_on_the_board_once() {
        let add = |id: &str| Edit::Add {
            id: id.into(),
            title: "T".into(),
            prompt: String::new(),
            project: "/p".into(),
            session_id: Some("s1".into()),
            depends_on: Vec::new(),
            auto_start: false,
            start_options: Map::new(),
        };
        let (tasks, _) = apply(Vec::new(), &add("a"), 1).unwrap();
        assert!(apply(tasks, &add("b"), 2).is_err());
    }

    #[test]
    fn the_board_has_room_for_so_much() {
        let mut tasks: Vec<Task> = (0..OPEN_MAX).map(|i| task(&i.to_string())).collect();
        let add = Edit::Add {
            id: "x".into(),
            title: "T".into(),
            prompt: String::new(),
            project: "/p".into(),
            session_id: None,
            depends_on: Vec::new(),
            auto_start: false,
            start_options: Map::new(),
        };
        assert!(apply(tasks.clone(), &add, 1).is_err());
        // Done ones do not count, and only the newest are kept.
        for (i, t) in tasks.iter_mut().enumerate() {
            t.done_at = Some(i as i64);
        }
        let (tasks, _) = apply(tasks, &add, 100).unwrap();
        assert_eq!(tasks.len(), 1 + DONE_KEPT);
        assert_eq!(tasks[1].done_at, Some((OPEN_MAX - 1) as i64));
    }

    #[test]
    fn columns_list_their_tasks() {
        let mut a = task("a");
        a.session_id = Some("s1".into());
        let mut b = task("b");
        b.done_at = Some(1);
        let mut c = task("c");
        c.done_at = Some(2);
        let tasks = vec![a, task("d"), b, c];
        let state = |id: &str| (id == "s1").then_some(LaunchedState::Working);
        let ids = |col| {
            in_column(&tasks, col, state)
                .iter()
                .map(|t| t.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Column::Running), ["a"]);
        assert_eq!(ids(Column::Todo), ["d"]);
        assert_eq!(ids(Column::Done), ["c", "b"]);
        assert!(ids(Column::Review).is_empty());
    }

    fn add(id: &str, depends_on: &[&str], auto_start: bool) -> Edit {
        Edit::Add {
            id: id.into(),
            title: format!("Task {id}"),
            prompt: String::new(),
            project: "/p".into(),
            session_id: None,
            depends_on: depends_on.iter().map(|d| d.to_string()).collect(),
            auto_start,
            start_options: Map::new(),
        }
    }

    fn depends(id: &str, on: &[&str]) -> Edit {
        Edit::Update {
            id: id.into(),
            title: None,
            prompt: None,
            done: None,
            depends_on: Some(on.iter().map(|d| d.to_string()).collect()),
            auto_start: None,
            start_options: None,
        }
    }

    fn done(id: &str, done: bool) -> Edit {
        Edit::Update {
            id: id.into(),
            title: None,
            prompt: None,
            done: Some(done),
            depends_on: None,
            auto_start: None,
            start_options: None,
        }
    }

    fn board(edits: &[Edit]) -> Vec<Task> {
        edits.iter().fold(Vec::new(), |tasks, edit| {
            apply(tasks, edit, 1).expect("edit applies").0
        })
    }

    #[test]
    fn a_board_written_before_dependencies_reads_without_them() {
        let text = r#"[
  {"id":"a","title":"Fix","prompt":"Fix it","project":"/p","sessionId":"s1","createdAt":3},
  {"id":"b","title":"Ship","project":"/p","doneAt":9,"createdAt":4}
]"#;
        let tasks = parse_board(text);
        assert_eq!(tasks.len(), 2);
        assert!(tasks.iter().all(|t| t.depends_on.is_empty()
            && !t.auto_start
            && t.start_options.is_empty()
            && t.previous_sessions.is_empty()
            && t.extra.is_empty()));
        assert_eq!(readiness(&tasks[0], &tasks), Readiness::Ready);
        // Written back, it gains no keys of the new fields.
        let written = serialize_board(&tasks);
        for key in ["dependsOn", "autoStart", "startOptions", "previousSessions"] {
            assert!(!written.contains(key), "{key} in {written}");
        }
        assert_eq!(parse_board(&written), tasks);
    }

    #[test]
    fn the_new_fields_round_trip() {
        let mut a = task("a");
        a.depends_on = vec!["b".into()];
        a.auto_start = true;
        a.start_options
            .insert("workspaceMode".into(), Value::from("worktree"));
        a.previous_sessions = vec!["s0".into()];
        let written = serialize_board(&[a.clone(), task("b")]);
        assert!(written.contains("\"dependsOn\""));
        assert_eq!(parse_board(&written)[0], a);
    }

    #[test]
    fn dependencies_must_be_on_the_board() {
        let tasks = board(&[add("a", &[], false)]);
        assert!(apply(tasks.clone(), &add("b", &["nope"], false), 2).is_err());
        assert!(apply(tasks.clone(), &depends("a", &["a"]), 2).is_err());
        let (tasks, added) = apply(tasks, &add("b", &["a", "a"], false), 2).unwrap();
        // Named twice, kept once.
        assert_eq!(added.unwrap().depends_on, ["a"]);
        assert!(apply(tasks, &depends("a", &["missing"]), 3).is_err());
    }

    #[test]
    fn a_cycle_is_refused() {
        // c waits on b, b on a.
        let tasks = board(&[
            add("a", &[], false),
            add("b", &["a"], false),
            add("c", &["b"], false),
        ]);
        assert_eq!(
            cycle(&tasks, "a", &["c".into()]),
            Some(vec!["a".to_string(), "c".into(), "b".into(), "a".into()])
        );
        let err = apply(tasks.clone(), &depends("a", &["c"]), 2).unwrap_err();
        assert!(err.contains("a → c → b → a"), "{err}");
        assert!(apply(tasks.clone(), &depends("a", &["b"]), 2).is_err());
        // A diamond is no cycle.
        let tasks = board(&[
            add("a", &[], false),
            add("b", &["a"], false),
            add("c", &["a"], false),
            add("d", &["b", "c"], false),
        ]);
        assert_eq!(cycle(&tasks, "d", &["b".into(), "c".into()]), None);
        assert!(apply(tasks, &depends("a", &["d"]), 2).is_err());
    }

    #[test]
    fn only_a_task_not_started_changes_what_it_waits_on() {
        let tasks = board(&[add("a", &[], false), add("b", &[], false)]);
        let link = Edit::Link {
            id: "b".into(),
            session_id: "s1".into(),
        };
        let (tasks, _) = apply(tasks, &link, 2).unwrap();
        assert!(apply(tasks.clone(), &depends("b", &["a"]), 3).is_err());
        let with_session = Edit::Add {
            id: "c".into(),
            title: "C".into(),
            prompt: String::new(),
            project: "/p".into(),
            session_id: Some("s2".into()),
            depends_on: vec!["a".into()],
            auto_start: false,
            start_options: Map::new(),
        };
        assert!(apply(tasks, &with_session, 3).is_err());
    }

    #[test]
    fn readiness_follows_what_is_done() {
        let tasks = board(&[
            add("a", &[], false),
            add("b", &[], false),
            add("c", &["a", "b"], false),
        ]);
        let c = |tasks: &[Task]| tasks.iter().find(|t| t.id == "c").unwrap().clone();
        match readiness(&c(&tasks), &tasks) {
            Readiness::Blocked(by) => {
                assert_eq!(
                    by.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                    ["a", "b"]
                )
            }
            other => panic!("{other:?}"),
        }
        let (tasks, _) = apply(tasks, &done("a", true), 2).unwrap();
        assert!(matches!(readiness(&c(&tasks), &tasks), Readiness::Blocked(by) if by.len() == 1));
        let (tasks, _) = apply(tasks, &done("b", true), 3).unwrap();
        assert_eq!(readiness(&c(&tasks), &tasks).id(), "ready");
        // Reopened, it blocks again.
        let (tasks, _) = apply(tasks, &done("b", false), 4).unwrap();
        assert_eq!(readiness(&c(&tasks), &tasks).id(), "blocked");
        // Removed, it holds nothing up and leaves no dangling id.
        let (tasks, _) = apply(tasks, &Edit::Remove { id: "b".into() }, 5).unwrap();
        assert_eq!(c(&tasks).depends_on, ["a"]);
        assert_eq!(readiness(&c(&tasks), &tasks), Readiness::Ready);
    }

    #[test]
    fn auto_start_waits_for_the_last_dependency_marked_done() {
        let before = board(&[
            add("a", &[], false),
            add("b", &[], false),
            add("c", &["a", "b"], true),
            add("d", &["a"], false),
            add("e", &[], true),
        ]);
        let (after, _) = apply(before.clone(), &done("a", true), 2).unwrap();
        // c still waits on b; d does not start on its own; e was never blocked.
        assert!(newly_ready(&before, &after).is_empty());
        let (later, _) = apply(after.clone(), &done("b", true), 3).unwrap();
        let ids: Vec<&str> = newly_ready(&after, &later)
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(ids, ["c"]);
        // Marked done again, nothing new starts.
        let (again, _) = apply(later.clone(), &done("b", true), 4).unwrap();
        assert!(newly_ready(&later, &again).is_empty());
        // A blocker removed rather than done starts nothing.
        let (gone, _) = apply(after.clone(), &Edit::Remove { id: "b".into() }, 5).unwrap();
        assert!(newly_ready(&after, &gone).is_empty());
    }

    #[test]
    fn auto_start_never_passes_an_open_gate() {
        let gate = |id: &str| Edit::Gate {
            id: id.into(),
            question: "Ship it?".into(),
            options: vec!["Yes".into()],
        };
        let resolve = |id: &str| Edit::ResolveGate {
            id: id.into(),
            answer: "Yes".into(),
            by: "user",
        };
        let before = board(&[add("a", &[], false), add("c", &["a"], true), gate("c")]);
        // Its last dependency done, the gate still holds it.
        let (after, _) = apply(before.clone(), &done("a", true), 2).unwrap();
        assert!(newly_ready(&before, &after).is_empty());
        // Resolved, it starts.
        let (later, _) = apply(after.clone(), &resolve("c"), 3).unwrap();
        let ids: Vec<&str> = newly_ready(&after, &later)
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(ids, ["c"]);
        // A gate resolved while a dependency still blocks starts nothing.
        let before = board(&[add("a", &[], false), add("c", &["a"], true), gate("c")]);
        let (after, _) = apply(before.clone(), &resolve("c"), 2).unwrap();
        assert!(newly_ready(&before, &after).is_empty());
        // A gate on a task without autoStart starts nothing.
        let before = board(&[add("b", &[], false), gate("b")]);
        let (after, _) = apply(before.clone(), &resolve("b"), 2).unwrap();
        assert!(newly_ready(&before, &after).is_empty());
    }

    #[test]
    fn a_retry_keeps_the_runs_before_it() {
        let link = |session: &str| Edit::Link {
            id: "a".into(),
            session_id: session.into(),
        };
        let tasks = board(&[add("a", &[], false), link("s1")]);
        // The same link again (a retried call) changes nothing.
        let (tasks, _) = apply(tasks, &link("s1"), 2).unwrap();
        assert!(tasks[0].previous_sessions.is_empty());
        let (tasks, _) = apply(tasks, &link("s2"), 3).unwrap();
        let (tasks, touched) = apply(tasks, &link("s3"), 4).unwrap();
        let touched = touched.unwrap();
        assert_eq!(touched.session_id.as_deref(), Some("s3"));
        assert_eq!(touched.previous_sessions, ["s1", "s2"]);
        let mut tasks = tasks;
        for n in 4..(4 + PREVIOUS_KEPT + 2) {
            tasks = apply(tasks, &link(&format!("s{n}")), 5).unwrap().0;
        }
        assert_eq!(tasks[0].previous_sessions.len(), PREVIOUS_KEPT);
    }
}
