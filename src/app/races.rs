//! Races on the app (`races.rs` is the model): `sessions.race` starts each
//! entrant as `sessions.start` would, in a worktree of its own from one
//! commit, so the Bot's turn watches them as one group and gets one report;
//! the report waits for every entrant's diffstat (`race_report_ready`) and
//! carries them (`race_report`). Keep and the worktrees it clears are
//! `races/keep.rs`; the side-by-side view is `ui/race_view.rs`. The races
//! live in `races.json` in the data folder.

mod keep;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use gpui::Context;
use serde_json::{Map, Value, json};

use crate::app::BenCodeApp;
use crate::app::app_calls::Caller;
use crate::app_cli::input::{is_id, optional, required};
use crate::app_cli::server::{AppCall, Request};
use crate::races::{Entrant, EntrantSpec, Race, RaceBook, StatState, parse_entrants};
use crate::ui::region::Region;

/// How long one entrant's launch may take (its worktree included).
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct RaceState {
    pub book: RaceBook,
    /// Each entrant's diffstat by session, with the read it came from: a
    /// newer read wins over a slower older one.
    stats: HashMap<String, (u64, StatState)>,
    next_read: u64,
    /// The race view's Keep, waiting on its confirmation: (race, session).
    pub confirm_keep: Option<(String, String)>,
    /// Whether Keep also removes the other entrants' worktrees.
    pub remove_others: bool,
    /// What the last Keep of a race said: Ok(what was done) or Err(why not).
    pub notices: HashMap<String, Result<String, String>>,
    /// Races a Keep is running for.
    pub keeping: HashSet<String>,
}

impl RaceState {
    pub fn stat(&self, session_id: &str) -> Option<&StatState> {
        self.stats.get(session_id).map(|(_, stat)| stat)
    }
}

fn path() -> Option<PathBuf> {
    crate::storage::data_dir().map(|dir| dir.join(crate::races::FILE))
}

fn read_book() -> RaceBook {
    let Some(path) = path() else {
        return RaceBook::default();
    };
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            log::error!("{} is unreadable: {err}", path.display());
            RaceBook::default()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => RaceBook::default(),
        Err(err) => {
            log::error!("cannot read {}: {err}", path.display());
            RaceBook::default()
        }
    }
}

/// The newest book written so far: an older save landing late writes nothing.
static WRITTEN: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
static NEXT_SAVE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn write_book(seq: u64, book: &RaceBook) {
    let Some(path) = path() else {
        return;
    };
    let mut written = WRITTEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *written > seq {
        return;
    }
    *written = seq;
    let result = serde_json::to_vec_pretty(book)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, bytes)?;
            std::fs::rename(&tmp, &path)
        });
    if let Err(err) = result {
        log::error!("cannot write {}: {err}", path.display());
    }
}

impl BenCodeApp {
    /// At launch, off the UI thread: the races of earlier launches, less
    /// those whose threads are all gone.
    pub(crate) fn load_races(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async { read_book() });
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            let landed = this.update(cx, |this, cx| {
                // Races started while it loaded stay as they are.
                let started = std::mem::take(&mut this.races.book.races);
                this.races.book = loaded;
                for race in started {
                    this.races.book.put(race);
                }
                let sessions = &this.sessions;
                if this
                    .races
                    .book
                    .prune(|id| sessions.iter().any(|s| s.id == id))
                {
                    this.save_races(cx);
                }
            });
            if let Err(err) = landed {
                log::debug!("races loaded after app drop: {err:#}");
            }
        })
        .detach();
    }

    pub(crate) fn save_races(&self, cx: &gpui::App) {
        if !self.owns_data_folder() {
            return;
        }
        let book = self.races.book.clone();
        let seq = NEXT_SAVE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        cx.background_executor()
            .spawn(async move { write_book(seq, &book) })
            .detach();
    }

    /// `sessions.race` and `sessions.keep`.
    pub(crate) fn race_call(
        &mut self,
        caller: Caller,
        action: &str,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        match action {
            "sessions.race" => self.start_race(caller, input, call, cx),
            _ => self.keep_race_call(caller, input, call, cx),
        }
    }

    /// `sessions.race`: the base resolved once, then each entrant started
    /// in turn (`git worktree add` takes the repository's locks), and the
    /// race answered with what started.
    fn start_race(
        &mut self,
        caller: Caller,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let request_id = call.request.request_id.clone();
        let parsed = (|| {
            if !is_id(&request_id) {
                return Err("request ID must use letters, digits, underscores or hyphens".into());
            }
            let cwd = self.require_project(&caller, &input)?;
            let prompt = required(input.get("prompt"), "prompt", 240_000)?;
            let specs = parse_entrants(input.get("entrants"))?;
            let base = optional(input.get("worktreeBase"), "worktreeBase", 512)?;
            Ok::<_, String>((cwd, prompt, specs, base))
        })();
        let (cwd, prompt, specs, base) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return call.fail(error, true),
        };
        let id = format!("race-{request_id}");
        if let Some(known) = self.races.book.get(&id) {
            if known.bot.as_deref() != Some(caller.bot.as_str()) {
                return call.fail("That request ID was used for another race", true);
            }
            let mut value = self.race_value(known);
            value["alreadyStarted"] = json!(true);
            return call.answer(value);
        }
        // What every entrant's `sessions.start` shares.
        let mut common = Map::new();
        common.insert("prompt".into(), json!(prompt));
        common.insert("project".into(), json!(cwd));
        common.insert("workspaceMode".into(), json!("worktree"));
        for key in ["notifyOnComplete", "runtimeMode"] {
            if let Some(value) = input.get(key) {
                common.insert(key.into(), value.clone());
            }
        }
        let task = {
            let cwd = cwd.clone();
            cx.background_executor()
                .spawn(async move { crate::git::race::resolve_base(&cwd, base.as_deref()) })
        };
        cx.spawn(async move |this, cx| {
            let (sha, branch) = match task.await {
                Ok(base) => base,
                Err(err) => return call.fail(format!("{err:#}"), true),
            };
            common.insert("worktreeBase".into(), json!(sha));
            let race = Race {
                id: id.clone(),
                project: cwd,
                prompt,
                base_sha: sha,
                base_branch: branch,
                bot: Some(caller.bot.clone()),
                created_at: crate::app::now_ms(),
                entrants: Vec::new(),
                kept: None,
            };
            // In the book from the start: an entrant that stops at once
            // still finds its race.
            if this
                .update(cx, |this, _| this.races.book.put(race))
                .is_err()
            {
                return;
            }
            let mut errors = Vec::new();
            for (ix, spec) in specs.iter().enumerate() {
                let request = Request {
                    token: call.request.token.clone(),
                    action: "sessions.start".into(),
                    input: Value::Object(spec.start_input(&common)),
                    request_id: format!("{request_id}-{}", ix + 1),
                };
                let (inner, answer) = AppCall::inner(request);
                let start = spec.start_input(&common);
                let caller = caller.clone();
                let started =
                    this.update(cx, |this, cx| this.start_session(caller, start, inner, cx));
                if started.is_err() {
                    return;
                }
                let reply = cx
                    .background_executor()
                    .spawn(async move { answer.recv_timeout(LAUNCH_TIMEOUT) })
                    .await;
                let launched = match reply {
                    Ok(reply) if reply["ok"] == json!(true) => reply["result"]["id"]
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "the launch answered without a session".to_string()),
                    Ok(reply) => Err(reply["error"].as_str().unwrap_or("failed").to_string()),
                    Err(_) => Err("the launch timed out".to_string()),
                };
                match launched {
                    Ok(session) => {
                        let added = this.update(cx, |this, cx| {
                            this.add_entrant(&id, spec, &session, cx);
                        });
                        if added.is_err() {
                            return;
                        }
                    }
                    Err(error) => errors.push(
                        json!({ "harness": spec.harness, "model": spec.model, "error": error }),
                    ),
                }
            }
            let landed = this.update(cx, |this, cx| this.race_started(&id, errors, call, cx));
            if let Err(err) = landed {
                log::debug!("race started after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// A launched entrant joins its race, with the checkout it runs in.
    fn add_entrant(
        &mut self,
        race: &str,
        spec: &EntrantSpec,
        session: &str,
        cx: &mut Context<Self>,
    ) {
        let row = self.sessions.iter().find(|s| s.id == session);
        let entrant = Entrant {
            session_id: session.to_string(),
            harness: row.map_or_else(|| spec.harness.clone(), |s| s.harness.clone()),
            model: row
                .map(|s| s.model.clone())
                .or_else(|| spec.model.clone())
                .unwrap_or_default(),
            effort: spec.effort.clone(),
            worktree: row.and_then(|s| s.worktree_cwd.clone()),
            branch: row.and_then(|s| s.branch.clone()),
        };
        if let Some(race) = self.races.book.get_mut(race)
            && race.entrant(session).is_none()
        {
            race.entrants.push(entrant);
        }
        self.save_races(cx);
    }

    fn race_started(
        &mut self,
        id: &str,
        errors: Vec<Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let Some(race) = self.races.book.get(id) else {
            return call.fail("The race was lost while it started", true);
        };
        if race.entrants.is_empty() {
            self.races.book.races.retain(|r| r.id != id);
            self.save_races(cx);
            return call.fail(
                format!("No entrant could start: {}", Value::Array(errors)),
                true,
            );
        }
        let mut value = self.race_value(race);
        if !errors.is_empty() {
            value["errors"] = Value::Array(errors);
        }
        value["note"] = json!(
            "Each entrant runs on its own branch. Their results come back together; the user \
             can compare them side by side in BenCode. Keep one with sessions.keep only after \
             the user chose it."
        );
        call.answer(value);
        cx.notify();
    }

    /// A race as the CLI gives it, with each entrant's state and diffstat.
    pub(crate) fn race_value(&self, race: &Race) -> Value {
        crate::races::race_json(
            race,
            |id| self.launched_state(id).map(|s| s.label()),
            |id| self.races.stat(id).cloned(),
        )
    }

    /// The checkout an entrant runs in: its thread's, else the one it
    /// started with.
    pub(crate) fn entrant_checkout(&self, entrant: &Entrant) -> Option<(String, String)> {
        let row = self.sessions.iter().find(|s| s.id == entrant.session_id);
        let worktree = row
            .and_then(|s| s.worktree_cwd.clone())
            .filter(|_| !row.is_some_and(|s| s.worktree_removed))
            .or_else(|| entrant.worktree.clone())?;
        let branch = row
            .and_then(|s| s.branch.clone())
            .or_else(|| entrant.branch.clone())?;
        Some((worktree, branch))
    }

    /// Counts every entrant's diffstat again.
    pub(crate) fn refresh_race_stats(&mut self, race_id: &str, cx: &mut Context<Self>) {
        let Some(race) = self.races.book.get(race_id).cloned() else {
            return;
        };
        for entrant in &race.entrants {
            self.count_entrant(&race, entrant, cx);
        }
    }

    fn count_entrant(&mut self, race: &Race, entrant: &Entrant, cx: &mut Context<Self>) {
        self.races.next_read += 1;
        let read = self.races.next_read;
        let session = entrant.session_id.clone();
        let Some((worktree, _)) = self.entrant_checkout(entrant) else {
            let failed = StatState::Failed("No worktree".into());
            self.races.stats.insert(session, (read, failed));
            return;
        };
        self.races
            .stats
            .insert(session.clone(), (read, StatState::Counting));
        let base = race.base_sha.clone();
        let task = cx
            .background_executor()
            .spawn(async move { crate::git::race::diffstat(&worktree, &base) });
        cx.spawn(async move |this, cx| {
            let counted = task.await;
            let landed = this.update(cx, |this, cx| {
                if this.races.stats.get(&session).map(|(r, _)| *r) != Some(read) {
                    return;
                }
                let stat = match counted {
                    Ok(stat) => StatState::Ready(stat),
                    Err(err) => {
                        log::warn!("race diffstat of {session}: {err:#}");
                        StatState::Failed(format!("{err:#}"))
                    }
                };
                this.races.stats.insert(session, (read, stat));
                this.redraw_regions(&[Region::FilePane], cx);
                this.release_completions(cx);
            });
            if let Err(err) = landed {
                log::debug!("race diffstat after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// An entrant's turn ended: its diffstat is counted as it stopped, and
    /// a report holding it waits for the count.
    pub(crate) fn race_entrant_settled(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(race) = self.races.book.of_session(session_id).cloned() else {
            return;
        };
        if let Some(entrant) = race.entrant(session_id) {
            self.count_entrant(&race, entrant, cx);
        }
    }

    /// Whether a watched session's report may go: it is no entrant, or its
    /// diffstat is counted.
    pub(crate) fn race_report_ready(&self, session_id: &str) -> bool {
        self.races.book.of_session(session_id).is_none()
            || !matches!(self.races.stat(session_id), Some(StatState::Counting))
    }

    /// What a report about `sessions` adds for the races among them.
    pub(crate) fn race_report(&self, sessions: &[&str]) -> Option<String> {
        let mut seen = HashSet::new();
        let races: Vec<Value> = sessions
            .iter()
            .filter_map(|id| self.races.book.of_session(id))
            .filter(|race| seen.insert(race.id.clone()))
            .map(|race| self.race_value(race))
            .collect();
        crate::races::report_section(&races)
    }
}
