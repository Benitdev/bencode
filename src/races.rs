//! Races (BenCode's own, after Orca's parallel agents): one prompt run by
//! two to four harnesses or models at once, each in a worktree of its own
//! made from the same commit, compared side by side, and one of them kept.
//! Pure: what a race is (`races.json` in the data folder), the entrants a
//! call asks for, a branch's diffstat as git reports it, and what a race
//! reads as for the Bot that started it. Running one is `app/races.rs`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The file the races live in, in the data folder.
pub const FILE: &str = "races.json";
/// The fewest and most entrants a race takes.
pub const MIN_ENTRANTS: usize = 2;
pub const MAX_ENTRANTS: usize = 4;
/// How many files a report lists per entrant (the counts cover them all).
const REPORT_FILES: usize = 12;

/// One race: the prompt, the commit every entrant started from, the
/// branch a kept entrant is merged into, and the entrants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Race {
    pub id: String,
    /// The project's folder.
    pub project: String,
    pub prompt: String,
    /// The commit each worktree was made from: what diffstats compare to.
    pub base_sha: String,
    /// Where Keep merges: the branch the base named, or the project's
    /// branch when it started from HEAD; none on a detached HEAD.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// The Bot that started it, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    pub created_at: i64,
    pub entrants: Vec<Entrant>,
    /// The entrant kept, by its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
}

/// One entrant: its session and the checkout it runs in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entrant {
    pub session_id: String,
    pub harness: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
}

impl Race {
    pub fn entrant(&self, session_id: &str) -> Option<&Entrant> {
        self.entrants.iter().find(|e| e.session_id == session_id)
    }

    /// The prompt's first line, for a title.
    pub fn headline(&self) -> &str {
        self.prompt
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("Race")
    }
}

/// The races known, newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaceBook {
    pub races: Vec<Race>,
}

impl RaceBook {
    pub fn get(&self, id: &str) -> Option<&Race> {
        self.races.iter().find(|r| r.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Race> {
        self.races.iter_mut().find(|r| r.id == id)
    }

    /// The race a session runs in.
    pub fn of_session(&self, session_id: &str) -> Option<&Race> {
        self.races.iter().find(|r| r.entrant(session_id).is_some())
    }

    /// Adds `race`, or replaces the one with its id.
    pub fn put(&mut self, race: Race) {
        match self.get_mut(&race.id) {
            Some(known) => *known = race,
            None => self.races.push(race),
        }
    }

    /// Drops the races none of whose sessions are left; whether any went.
    pub fn prune(&mut self, exists: impl Fn(&str) -> bool) -> bool {
        let before = self.races.len();
        self.races
            .retain(|r| r.entrants.iter().any(|e| exists(&e.session_id)));
        self.races.len() != before
    }
}

/// What an entrant was asked to run with, from `sessions.race`'s input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntrantSpec {
    pub harness: String,
    pub account_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl EntrantSpec {
    /// The `sessions.start` input it launches with.
    pub fn start_input(&self, base: &Map<String, Value>) -> Map<String, Value> {
        let mut input = base.clone();
        input.insert("harness".into(), json!(self.harness));
        if let Some(model) = &self.model {
            input.insert("model".into(), json!(model));
        }
        if let Some(account) = &self.account_id {
            input.insert("accountId".into(), json!(account));
        }
        if let Some(effort) = &self.effort {
            input.insert("effort".into(), json!(effort));
        }
        input
    }
}

/// `entrants`: an array of 2–4 `{harness, model?, effort?}`, each checked
/// for its shape (the catalog checks the names once each is planned).
pub fn parse_entrants(value: Option<&Value>) -> Result<Vec<EntrantSpec>, String> {
    let shape = format!(
        "entrants must be an array of {MIN_ENTRANTS} to {MAX_ENTRANTS} objects like \
         {{\"harness\":\"codex\",\"model\":\"codex:...\",\"effort\":\"high\"}}"
    );
    let list = value
        .and_then(Value::as_array)
        .ok_or_else(|| shape.clone())?;
    if !(MIN_ENTRANTS..=MAX_ENTRANTS).contains(&list.len()) {
        return Err(shape);
    }
    let text =
        |item: &Map<String, Value>, key: &str, max: usize| -> Result<Option<String>, String> {
            match item.get(key) {
                None => Ok(None),
                Some(Value::String(s)) if !s.trim().is_empty() && s.chars().count() <= max => {
                    Ok(Some(s.trim().to_string()))
                }
                Some(_) => Err(format!("entrant {key} must be a non-empty string")),
            }
        };
    list.iter()
        .map(|item| {
            let item = item.as_object().ok_or_else(|| shape.clone())?;
            if let Some(unknown) = item
                .keys()
                .find(|k| !matches!(k.as_str(), "harness" | "model" | "effort" | "accountId"))
            {
                return Err(format!("Unknown entrant field: {unknown}"));
            }
            let harness = text(item, "harness", 64)?
                .ok_or_else(|| "Every entrant needs a harness".to_string())?;
            Ok(EntrantSpec {
                harness,
                account_id: text(item, "accountId", 80)?,
                model: text(item, "model", 512)?,
                effort: text(item, "effort", 128)?,
            })
        })
        .collect()
}

/// One file's lines added and removed (none for a binary file).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStat {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
}

/// A branch's changes since the race's base, the working tree's included.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diffstat {
    pub files: Vec<FileStat>,
}

impl Diffstat {
    pub fn added(&self) -> usize {
        self.files.iter().map(|f| f.added).sum()
    }

    pub fn removed(&self) -> usize {
        self.files.iter().map(|f| f.removed).sum()
    }

    /// As a report gives it: the totals and the largest files.
    pub fn to_json(&self) -> Value {
        let mut files: Vec<&FileStat> = self.files.iter().collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.added + f.removed));
        json!({
            "files": self.files.len(),
            "insertions": self.added(),
            "deletions": self.removed(),
            "largest": files.into_iter().take(REPORT_FILES).collect::<Vec<_>>(),
        })
    }
}

/// `git diff --numstat -z --no-renames`: `added\tremoved\tpath\0` per
/// file, `-` for both counts when it is binary.
pub fn parse_numstat(text: &str) -> Vec<FileStat> {
    text.split('\0')
        .filter_map(|record| {
            let mut parts = record.splitn(3, '\t');
            let (added, removed, path) = (parts.next()?, parts.next()?, parts.next()?);
            let path = path.trim_matches('\n');
            if path.is_empty() {
                return None;
            }
            let binary = added == "-" && removed == "-";
            Some(FileStat {
                path: path.to_string(),
                added: added.trim().parse().unwrap_or(0),
                removed: removed.trim().parse().unwrap_or(0),
                binary,
            })
        })
        .collect()
}

/// The lines a new file adds: none for one that looks binary.
pub fn new_file_stat(path: &str, bytes: &[u8]) -> FileStat {
    let binary = bytes.contains(&0);
    let added = if binary {
        0
    } else {
        let lines = bytes.iter().filter(|b| **b == b'\n').count();
        lines + usize::from(bytes.last().is_some_and(|b| *b != b'\n'))
    };
    FileStat {
        path: path.to_string(),
        added,
        removed: 0,
        binary,
    }
}

/// Where an entrant's diffstat is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatState {
    Counting,
    Ready(Diffstat),
    Failed(String),
}

impl StatState {
    fn to_json(&self) -> Value {
        match self {
            Self::Counting => json!({ "counting": true }),
            Self::Ready(stat) => stat.to_json(),
            Self::Failed(error) => json!({ "error": error }),
        }
    }
}

/// An entrant as a report gives it: who ran, where, how it went and what
/// it changed. `state` is its session's (`LaunchedState::label`).
pub fn entrant_json(entrant: &Entrant, state: Option<&str>, stat: Option<&StatState>) -> Value {
    let mut value = json!({
        "sessionId": entrant.session_id,
        "harness": entrant.harness,
        "model": entrant.model,
        "branch": entrant.branch,
        "worktree": entrant.worktree,
        "state": state.unwrap_or("Missing"),
    });
    if let Some(effort) = &entrant.effort {
        value["effort"] = json!(effort);
    }
    if let Some(stat) = stat {
        value["diffstat"] = stat.to_json();
    }
    value
}

/// A race as `sessions.race`, `sessions.keep` and its report give it.
pub fn race_json(
    race: &Race,
    state: impl Fn(&str) -> Option<&'static str>,
    stat: impl Fn(&str) -> Option<StatState>,
) -> Value {
    json!({
        "raceId": race.id,
        "project": race.project,
        "baseCommit": race.base_sha,
        "baseBranch": race.base_branch,
        "kept": race.kept,
        "entrants": race
            .entrants
            .iter()
            .map(|e| entrant_json(e, state(&e.session_id), stat(&e.session_id).as_ref()))
            .collect::<Vec<_>>(),
    })
}

/// What a Bot's completion report adds for the races among its sessions:
/// each race whole, and that keeping one waits for the user.
pub fn report_section(races: &[Value]) -> Option<String> {
    if races.is_empty() {
        return None;
    }
    Some(format!(
        "\n\nSome of these sessions are entrants of a race: the same prompt run by \
         several agents, each on its own branch from baseCommit. Compare them (the \
         diffstats below, sessions.read for what each said) and recommend one. The user \
         can compare them side by side in BenCode. Keep one with app sessions.keep only \
         after the user agreed to it: it merges that branch into baseBranch.\n\n{}",
        json!({ "races": races })
    ))
}

/// Why Keep cannot merge now, from the project's checkout: the branch it
/// is on and whether it has changes of its own.
pub fn keep_blocker(
    base_branch: Option<&str>,
    project_branch: Option<&str>,
    project_dirty: bool,
    merging: bool,
) -> Option<String> {
    let Some(base) = base_branch else {
        return Some(
            "The race started from a detached HEAD, so there is no branch to keep it on. \
             Merge the entrant's branch by hand."
                .into(),
        );
    };
    if merging {
        return Some("The project is in the middle of a merge; finish or abort it first.".into());
    }
    if project_branch != Some(base) {
        return Some(format!(
            "The project is on {}, not {base}. Check out {base} in the project first.",
            project_branch.unwrap_or("a detached HEAD")
        ));
    }
    if project_dirty {
        return Some(format!(
            "The project has uncommitted changes on {base}. Commit or stash them first; \
             Keep never overwrites them."
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn race() -> Race {
        Race {
            id: "race-1".into(),
            project: "/src/app".into(),
            prompt: "\n  Fix the login redirect\nand test it".into(),
            base_sha: "abc123".into(),
            base_branch: Some("main".into()),
            bot: Some("bot-1".into()),
            created_at: 1,
            entrants: vec![
                Entrant {
                    session_id: "s1".into(),
                    harness: "claude".into(),
                    model: "claude:opus".into(),
                    effort: None,
                    worktree: Some("/src/app-worktrees/a".into()),
                    branch: Some("a".into()),
                },
                Entrant {
                    session_id: "s2".into(),
                    harness: "codex".into(),
                    model: "codex:gpt".into(),
                    effort: Some("high".into()),
                    worktree: Some("/src/app-worktrees/b".into()),
                    branch: Some("b".into()),
                },
            ],
            kept: None,
        }
    }

    #[test]
    fn entrants_are_checked() {
        let ok = json!([{ "harness": "claude" }, { "harness": "codex", "model": "codex:x", "effort": "high" }]);
        let specs = parse_entrants(Some(&ok)).unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[1].effort.as_deref(), Some("high"));
        assert!(parse_entrants(None).is_err());
        assert!(parse_entrants(Some(&json!([{ "harness": "claude" }]))).is_err());
        let five = json!([{"harness":"a"},{"harness":"a"},{"harness":"a"},{"harness":"a"},{"harness":"a"}]);
        assert!(parse_entrants(Some(&five)).is_err());
        let err = parse_entrants(Some(
            &json!([{ "harness": "a" }, { "harness": "b", "x": 1 }]),
        ))
        .unwrap_err();
        assert_eq!(err, "Unknown entrant field: x");
        assert!(parse_entrants(Some(&json!([{ "model": "m" }, { "harness": "b" }]))).is_err());
        assert!(parse_entrants(Some(&json!([{ "harness": "" }, { "harness": "b" }]))).is_err());

        let base: Map<String, Value> = [("prompt".to_string(), json!("go"))].into_iter().collect();
        let input = specs[1].start_input(&base);
        assert_eq!(input["prompt"], "go");
        assert_eq!(input["model"], "codex:x");
        assert!(!specs[0].start_input(&base).contains_key("model"));
    }

    #[test]
    fn a_book_finds_races_by_session_and_forgets_empty_ones() {
        let mut book = RaceBook::default();
        book.put(race());
        let mut kept = race();
        kept.kept = Some("s2".into());
        book.put(kept);
        assert_eq!(book.races.len(), 1);
        assert_eq!(book.of_session("s2").unwrap().kept.as_deref(), Some("s2"));
        assert!(book.of_session("s3").is_none());
        assert_eq!(
            book.get("race-1").unwrap().headline(),
            "Fix the login redirect"
        );
        assert!(!book.prune(|id| id == "s1"));
        assert!(book.prune(|_| false));
        assert!(book.races.is_empty());
    }

    #[test]
    fn races_round_trip_through_json() {
        let book = RaceBook {
            races: vec![race()],
        };
        let text = serde_json::to_string(&book).unwrap();
        assert!(text.contains("\"baseSha\":\"abc123\""));
        assert_eq!(serde_json::from_str::<RaceBook>(&text).unwrap(), book);
    }

    #[test]
    fn numstat_reads_text_and_binary_files() {
        let text = "3\t1\tsrc/a.rs\0-\t-\tlogo.png\0\n10\t0\tdocs/new file.md\0";
        let files = parse_numstat(text);
        assert_eq!(files.len(), 3);
        assert_eq!((files[0].added, files[0].removed), (3, 1));
        assert!(files[1].binary);
        assert_eq!(files[2].path, "docs/new file.md");
        let stat = Diffstat { files };
        assert_eq!((stat.added(), stat.removed()), (13, 1));
        assert!(parse_numstat("").is_empty());
    }

    #[test]
    fn a_new_file_counts_its_lines() {
        assert_eq!(new_file_stat("a", b"one\ntwo\n").added, 2);
        assert_eq!(new_file_stat("a", b"one\ntwo").added, 2);
        assert_eq!(new_file_stat("a", b"").added, 0);
        let binary = new_file_stat("a", b"\x89PNG\0\0");
        assert!(binary.binary && binary.added == 0);
    }

    #[test]
    fn a_report_lists_every_entrant_with_its_diffstat() {
        let stat = Diffstat {
            files: vec![
                FileStat {
                    path: "small".into(),
                    added: 1,
                    removed: 0,
                    binary: false,
                },
                FileStat {
                    path: "big".into(),
                    added: 30,
                    removed: 5,
                    binary: false,
                },
            ],
        };
        let value = race_json(
            &race(),
            |id| Some(if id == "s1" { "Done" } else { "Failed" }),
            |id| {
                Some(if id == "s1" {
                    StatState::Ready(stat.clone())
                } else {
                    StatState::Failed("gone".into())
                })
            },
        );
        assert_eq!(value["raceId"], "race-1");
        assert_eq!(value["baseBranch"], "main");
        let first = &value["entrants"][0];
        assert_eq!(first["state"], "Done");
        assert_eq!(first["diffstat"]["insertions"], 31);
        assert_eq!(first["diffstat"]["files"], 2);
        assert_eq!(first["diffstat"]["largest"][0]["path"], "big");
        assert!(first.get("effort").is_none());
        let second = &value["entrants"][1];
        assert_eq!(second["effort"], "high");
        assert_eq!(second["diffstat"]["error"], "gone");

        assert!(report_section(&[]).is_none());
        let section = report_section(&[value]).unwrap();
        assert!(section.contains("sessions.keep only after the user agreed"));
        assert!(section.contains("\"raceId\":\"race-1\""));
    }

    #[test]
    fn keep_waits_for_a_clean_checkout_of_the_base_branch() {
        assert!(keep_blocker(None, Some("main"), false, false).is_some());
        assert!(
            keep_blocker(Some("main"), Some("dev"), false, false)
                .unwrap()
                .contains("Check out main")
        );
        assert!(
            keep_blocker(Some("main"), None, false, false)
                .unwrap()
                .contains("detached HEAD")
        );
        assert!(
            keep_blocker(Some("main"), Some("main"), true, false)
                .unwrap()
                .contains("uncommitted")
        );
        assert!(keep_blocker(Some("main"), Some("main"), false, true).is_some());
        assert_eq!(keep_blocker(Some("main"), Some("main"), false, false), None);
    }
}
