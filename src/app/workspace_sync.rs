//! Cached view of the active workspace (git + filesystem).
//!
//! Render functions must never shell out to git or walk the disk: GPUI
//! re-renders on every streamed token. Everything here is loaded on the
//! background executor and swapped in atomically; views read the cache.

use std::collections::{HashMap, HashSet};
use std::thread::ScopedJoinHandle;
use std::time::{Duration, Instant};

use gpui::Context;

use crate::app::BenCodeApp;
use crate::git::{self, GitDetailedStatus, GitFileChange};

/// MonoCode re-reads git state this often (`GIT_POLL_MS`).
const GIT_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// While another app has focus, one poll in this many ticks (10s): agent
/// edits still show, without three `git`s every two seconds in the
/// background. The first tick after focus returns polls.
const GIT_POLL_INACTIVE_EVERY: u32 = 5;
/// VS Code's `git.autofetchPeriod` (180s): how stale a directory's remote
/// refs may get before the background fetch runs again.
const AUTO_FETCH_INTERVAL: Duration = Duration::from_secs(180);
/// How often the auto-fetch loop looks at the open directory, so switching
/// to a project that was never fetched does not wait a full period.
const AUTO_FETCH_TICK: Duration = Duration::from_secs(30);
/// Focusing the window fetches when the last fetch is older than this.
const FOCUS_FETCH_AGE: Duration = Duration::from_secs(60);
/// Maximum number of per-directory snapshots kept warm in memory.
const MAX_SNAPSHOTS: usize = 16;

#[derive(Default)]
pub struct WorkspaceCache {
    /// Directory the cache was loaded for.
    pub cwd: String,
    pub branches: Vec<git::Branch>,
    pub changes: Vec<GitFileChange>,
    pub worktrees: Vec<crate::git::Worktree>,
    /// Last failed git action, shown in a dialog until dismissed.
    pub git_error: Option<crate::ui::git_changes_panel::GitError>,
    /// MonoCode `GitInfo.repo`: the repository name session cards show.
    pub repo: Option<String>,
    /// `git::state_fingerprint` of the loaded snapshot.
    fingerprint: Option<git::StateFingerprint>,
    generation: u64,
    /// The `generation` whose load last landed; behind `generation` while
    /// a load is in flight.
    loaded_generation: u64,
    /// Incremented only when refs/worktrees reload or switch cwd, so status-only
    /// refreshes do not invalidate an in-flight `fill_worktree_statuses` task.
    worktrees_generation: u64,
    /// Each directory's last snapshot, shown at once when the workspace
    /// returns to it while a fresh one loads (MonoCode `indexByCwd`).
    snapshots: HashMap<String, Snapshot>,
    /// Insertion/access order for bounding `snapshots`.
    snapshot_order: std::collections::VecDeque<String>,
    /// A background `git fetch` is running.
    fetching: bool,
    /// When each directory's remote refs were last fetched.
    fetched_at: HashMap<String, Instant>,
    /// The window is out of sight (minimized, fully covered, on another
    /// Space or a sleeping display): the git poll and the auto fetch wait.
    pub hidden: bool,
    /// Threads whose turn ended since the last snapshot landed: the agent
    /// may have checked out another branch, so the next snapshot of their
    /// checkout sets the branch they show.
    pub turn_ended: HashSet<String>,
}

impl WorkspaceCache {
    fn record_snapshot(&mut self, cwd: String, mut snapshot: Snapshot) {
        snapshot.loaded_at.get_or_insert_with(Instant::now);
        self.snapshot_order.retain(|k| k != &cwd);
        self.snapshot_order.push_back(cwd.clone());
        self.snapshots.insert(cwd, snapshot);
        while self.snapshots.len() > MAX_SNAPSHOTS {
            let Some(oldest) = self.snapshot_order.pop_front() else {
                break;
            };
            if oldest == self.cwd {
                self.snapshot_order.push_back(oldest);
                if self.snapshot_order.len() <= 1 {
                    break;
                }
                continue;
            }
            self.snapshots.remove(&oldest);
        }
    }

    /// The checkout `cwd` is in, which git actions, their busy state and
    /// the commit draft are kept by: two folders of one repository share
    /// it, a worktree has its own. Before `cwd`'s snapshot knows it, the
    /// nearest known checkout around `cwd`, else `cwd`.
    pub fn checkout_key(&self, cwd: &str) -> String {
        if let Some(root) = self.known_checkout(cwd) {
            return root.to_string();
        }
        self.snapshots
            .values()
            .filter_map(|s| s.refs.root.as_deref())
            .filter(|root| crate::app::is_path_in_project(cwd, root))
            .max_by_key(|root| root.len())
            .unwrap_or(cwd)
            .to_string()
    }

    /// The checkout `cwd`'s own snapshot found it in; `None` until that
    /// snapshot lands, or outside a repository.
    pub fn known_checkout(&self, cwd: &str) -> Option<&str> {
        self.snapshots.get(cwd)?.refs.root.as_deref()
    }

    /// Uncommitted lines in `project` as of its last snapshot (`HEAD` -> worktree),
    /// matching `git::diff_stats`. Returns `None` when `project` is a subdirectory
    /// of a wider checkout, since `snapshot.changes` covers the whole checkout.
    pub fn cached_diff_stats(&self, project: &str) -> Option<(usize, usize)> {
        self.cached_diff_stats_at(project).map(|(stats, _)| stats)
    }

    /// Same as [`cached_diff_stats`], alongside when the snapshot was loaded so
    /// callers do not treat a stale snapshot as freshly fetched.
    pub fn cached_diff_stats_at(&self, project: &str) -> Option<((usize, usize), Instant)> {
        let (_, snapshot) = self
            .snapshots
            .iter()
            .find(|(cwd, _)| crate::app::same_project_path(cwd, project))?;
        if let Some(root) = snapshot.refs.root.as_deref()
            && !crate::app::same_project_path(root, project)
        {
            return None;
        }
        let loaded_at = snapshot.loaded_at?;
        let stats = snapshot.changes.iter().fold((0, 0), |(add, del), f| {
            (add + f.additions, del + f.deletions)
        });
        Some((stats, loaded_at))
    }

    /// Records a loaded snapshot and advances `worktrees_generation` only when
    /// refs reloaded (status-only refreshes preserve any already-filled worktrees).
    fn record_loaded_snapshot(
        &mut self,
        cwd: String,
        mut snapshot: Snapshot,
        generation: u64,
        refs_reloaded: bool,
    ) -> u64 {
        self.loaded_generation = generation;
        if refs_reloaded {
            self.worktrees_generation = self.worktrees_generation.wrapping_add(1);
        } else if let Some(prev) = self.snapshots.get(&cwd) {
            merge_worktree_statuses(&mut snapshot.refs.worktrees, &prev.refs.worktrees);
        }
        self.record_snapshot(cwd, snapshot);
        self.worktrees_generation
    }

    /// Merges background worktree statuses if `cwd` and `worktrees_generation`
    /// are still current.
    fn apply_worktree_statuses(
        &mut self,
        cwd: &str,
        worktrees_generation: u64,
        filled: &[git::Worktree],
    ) -> bool {
        if self.cwd != cwd || self.worktrees_generation != worktrees_generation {
            return false;
        }
        merge_worktree_statuses(&mut self.worktrees, filled);
        if let Some(snap) = self.snapshots.get_mut(cwd) {
            merge_worktree_statuses(&mut snap.refs.worktrees, filled);
        }
        true
    }
}

#[derive(Clone, Default)]
struct Snapshot {
    fingerprint: Option<git::StateFingerprint>,
    status: GitDetailedStatus,
    changes: Vec<GitFileChange>,
    refs: RefsState,
    loaded_at: Option<Instant>,
}

/// The parts of a snapshot that only change when refs or config move. A new
/// snapshot field goes here when it depends on refs alone, else it is read
/// with `read_local_state`; the wrong home shows stale data.
#[derive(Clone, Default)]
struct RefsState {
    sync: git::sync::SyncInfo,
    history: Vec<git::sync::HistoryCommit>,
    branches: Vec<git::Branch>,
    worktrees: Vec<crate::git::Worktree>,
    repo: Option<String>,
    /// `git::sync::checkout_root`: the checkout `cwd` is in.
    root: Option<String>,
}

/// How much of the workspace a refresh reloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RefreshScope {
    /// History, branches, worktrees, sync info and the repo name.
    pub refs: bool,
    /// The `git ls-files` index behind Go to File and `@` mentions.
    pub file_index: bool,
}

impl RefreshScope {
    pub(crate) const FULL: Self = Self {
        refs: true,
        file_index: true,
    };
}

/// What a poll that saw `new` must reload, given the loaded `old`; `None`
/// when nothing changed.
fn scope_for(
    old: Option<git::StateFingerprint>,
    new: git::StateFingerprint,
) -> Option<RefreshScope> {
    let Some(old) = old else {
        return Some(RefreshScope::FULL);
    };
    if old.refs != new.refs {
        Some(RefreshScope::FULL)
    } else if old.paths != new.paths {
        Some(RefreshScope {
            refs: false,
            file_index: true,
        })
    } else if old.tree != new.tree {
        Some(RefreshScope {
            refs: false,
            file_index: false,
        })
    } else {
        None
    }
}

/// Runs the snapshot's git reads side by side: each is its own `git`
/// process, so the wall time is the slowest one rather than their sum.
/// With `reuse` (the refs state of the last snapshot and the refs
/// fingerprint it was loaded for) only the status is read.
fn load_snapshot(cwd: &str, reuse: Option<(RefsState, u64)>) -> Snapshot {
    if let Some((refs, refs_fingerprint)) = reuse {
        let local = git::read_local_state(cwd);
        return Snapshot {
            // The refs part stays the one `refs` was read for, so a ref
            // that moved since still shows as a change to the next poll.
            fingerprint: local.fingerprint.map(|fingerprint| git::StateFingerprint {
                refs: refs_fingerprint,
                ..fingerprint
            }),
            status: local.status,
            changes: local.changes,
            refs,
            loaded_at: Some(Instant::now()),
        };
    }
    std::thread::scope(|scope| {
        let worktrees = scope.spawn(|| {
            crate::git::worktrees::list_worktrees_fast(cwd).unwrap_or_else(|err| {
                // Expected for folders that are not git repositories.
                log::debug!("no worktrees for {cwd}: {err:#}");
                Vec::new()
            })
        });
        let repo_and_root = scope.spawn(|| git::sync::repo_name_and_root(cwd));
        let status_pass = git::StatusPass::read(cwd);
        let header = status_pass.as_ref().map(git::StatusPass::branch);
        let base = git::sync::RepoBase::read_with_header(cwd, header);
        let refs_slice = (!base.refs_bytes.is_empty()).then_some(base.refs_bytes.as_slice());
        // One `git status` feeds the fingerprint, status and changes; one `for-each-ref`
        // feeds the ref fingerprint, branches and default branch.
        let (local, sync, history) = std::thread::scope(|inner| {
            let local = inner.spawn(|| {
                status_pass.as_ref().map_or_else(
                    || git::read_local_state(cwd),
                    |pass| git::read_local_state_with(cwd, pass, refs_slice),
                )
            });
            let sync = inner.spawn(|| {
                if can_read_sync_info(cwd) {
                    git::sync::sync_info_from_header(cwd, &base, header)
                } else {
                    Default::default()
                }
            });
            let history = match header {
                Some(h) => git::sync::history_from_head(cwd, &base, h.oid.as_deref()),
                None => git::sync::history_from(cwd, &base),
            };
            (joined(local, "status"), joined(sync, "sync info"), history)
        });
        let branches = git::list_branches_from_refs(
            header
                .and_then(|h| h.head.as_deref())
                .or(sync.branch.as_deref()),
            &base.local_branches,
            &base.remote_branches,
        );
        let (repo, root) = joined(repo_and_root, "repo name");
        Snapshot {
            fingerprint: local.fingerprint,
            status: local.status,
            changes: local.changes,
            refs: RefsState {
                sync,
                history,
                branches,
                worktrees: joined(worktrees, "worktrees"),
                repo,
                root,
            },
            loaded_at: Some(Instant::now()),
        }
    })
}

fn joined<T: Default>(handle: ScopedJoinHandle<'_, T>, what: &str) -> T {
    handle.join().unwrap_or_else(|_| {
        log::error!("loading git {what} panicked");
        T::default()
    })
}

/// Merges async status results (`dirty`, `unpushed`, `missing`, `status_error`)
/// into `current` only for entries still matching by `(path, head)`.
fn merge_worktree_statuses(current: &mut [git::Worktree], filled: &[git::Worktree]) {
    for tree in current.iter_mut() {
        if let Some(updated) = filled
            .iter()
            .find(|u| u.path == tree.path && u.head == tree.head)
        {
            tree.missing = updated.missing;
            tree.dirty = updated.dirty;
            tree.unpushed = updated.unpushed;
            tree.status_error = updated.status_error.clone();
        }
    }
}

impl BenCodeApp {
    /// The open folder's snapshot (a model: `workspace_state`).
    pub fn workspace<'a>(&self, cx: &'a gpui::App) -> &'a WorkspaceCache {
        self.workspace_state.read(cx)
    }

    /// Changes the snapshot; the caller redraws (the app's notify, or the
    /// model's, which the regions showing git state follow).
    pub fn workspace_mut<R>(
        &self,
        cx: &mut gpui::App,
        change: impl FnOnce(&mut WorkspaceCache) -> R,
    ) -> R {
        self.workspace_state.update(cx, |cache, _| change(cache))
    }
}

impl BenCodeApp {
    /// The directory the workspace views describe: the focused worktree cwd,
    /// or the open thread's cwd, falling back to the current project directory.
    pub fn workspace_cwd(&self) -> String {
        if let Some(focus) = self.worktree_focus() {
            return focus.path.clone();
        }
        if let Some(session) = self
            .selected_session_id
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|s| s.id == id))
            && !session.cwd.is_empty()
            && crate::app::is_path_in_project(&session.cwd, &self.current_cwd)
        {
            return session.work_dir().to_string();
        }
        self.current_cwd.clone()
    }

    /// Reloads everything the workspace views show.
    pub fn refresh_workspace(&mut self, cx: &mut Context<Self>) {
        self.refresh_workspace_scoped(RefreshScope::FULL, cx);
    }

    /// The poll's refresh: only what `scope` says changed is read again.
    fn refresh_workspace_scoped(&mut self, mut scope: RefreshScope, cx: &mut Context<Self>) {
        self.refresh_skills(false, cx);
        let cwd = self.workspace_cwd();
        if self.workspace(cx).cwd != cwd {
            self.show_cached_snapshot(&cwd, cx);
            scope = RefreshScope::FULL;
        }
        if scope.file_index {
            // MonoCode keeps the composer's file index for its folder, so `@`
            // labels paint before the picker is ever opened.
            self.index_project_files(cx);
        }
        // Without a snapshot that knows its refs, everything is read.
        let reuse = (!scope.refs)
            .then(|| self.workspace(cx).snapshots.get(&cwd))
            .flatten()
            .and_then(|last| Some((last.refs.clone(), last.fingerprint?.refs)));
        let refs_reloaded = reuse.is_none();
        let generation = self.workspace_mut(cx, |cache| {
            cache.generation += 1;
            cache.generation
        });
        let load_cwd = cwd.clone();
        let task = cx
            .background_executor()
            .spawn(async move { load_snapshot(&load_cwd, reuse) });

        cx.spawn(async move |this, cx| {
            let snapshot = task.await;
            let landed = this.update(cx, |app, cx| {
                if app.workspace(cx).generation != generation {
                    return; // a newer refresh superseded this one
                }
                let worktrees_to_fill = refs_reloaded
                    .then(|| {
                        (!snapshot.refs.worktrees.is_empty())
                            .then(|| snapshot.refs.worktrees.clone())
                    })
                    .flatten();
                let worktrees_generation = app.workspace_mut(cx, |cache| {
                    cache.record_loaded_snapshot(
                        cwd.clone(),
                        snapshot.clone(),
                        generation,
                        refs_reloaded,
                    )
                });
                app.apply_snapshot(cwd.clone(), snapshot, refs_reloaded, cx);
                app.follow_agent_checkout(&cwd, cx);
                app.reload_working_tree_docs(&cwd, cx);
                app.reload_session_reviews(&cwd, cx);
                app.refresh_git_actions_in(&cwd, cx);
                app.refresh_file_tree(cx);
                app.recheck_open_files_on_disk(cx);
                // No app notify: `apply_snapshot` notified the snapshot's
                // model, which the regions showing git state follow; the
                // terminal dock shows none.
                crate::startup_trace::landed(
                    crate::startup_trace::WORKSPACE,
                    "workspace snapshot landed",
                    cx,
                );
                app.run_deferred_launch_jobs(cx);
                if let Some(worktrees) = worktrees_to_fill
                    && !crate::app::frame_bench::enabled()
                    && !crate::app::snapshots_enabled()
                {
                    let wt_cwd = cwd.clone();
                    let wt_task = cx.background_executor().spawn(async move {
                        crate::git::worktrees::fill_worktree_statuses(&wt_cwd, worktrees)
                    });
                    cx.spawn(async move |this, cx| {
                        let result = wt_task.await;
                        let filled = match result {
                            Ok(filled) => filled,
                            Err(err) => {
                                log::debug!("worktree status fill for {cwd}: {err:#}");
                                return;
                            }
                        };
                        let updated = this.update(cx, |app, cx| {
                            app.workspace_state.update(cx, |cache, cx| {
                                if cache.apply_worktree_statuses(
                                    &cwd,
                                    worktrees_generation,
                                    &filled,
                                ) {
                                    cx.notify();
                                }
                            });
                        });
                        if let Err(err) = updated {
                            log::debug!("worktree status fill after app drop: {err:#}");
                        }
                    })
                    .detach();
                }
            });
            if let Err(err) = landed {
                log::debug!("workspace snapshot after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Moving to another directory: its last snapshot if there is one,
    /// otherwise an empty workspace, never the previous directory's data.
    fn show_cached_snapshot(&mut self, cwd: &str, cx: &mut Context<Self>) {
        let snapshot = self.workspace_mut(cx, |cache| {
            cache.git_error = None;
            cache.worktrees_generation = cache.worktrees_generation.wrapping_add(1);
            cache.snapshots.get(cwd).cloned().unwrap_or_default()
        });
        self.apply_snapshot(cwd.to_string(), snapshot, true, cx);
        cx.notify();
    }

    /// `refs_changed`: the snapshot's refs state is not the one shown, so
    /// the commit graph is laid out again.
    fn apply_snapshot(
        &mut self,
        cwd: String,
        snapshot: Snapshot,
        refs_changed: bool,
        cx: &mut Context<Self>,
    ) {
        let key = self.workspace(cx).checkout_key(&cwd);
        self.show_checkout(key, cx);
        self.git_status = snapshot.status;
        self.follow_checkout_branch(&cwd);
        self.file_tree.invalidate_tints();
        let refs = refs_changed.then_some(snapshot.refs);
        if let Some(refs) = &refs {
            let head = |history: &[crate::git::sync::HistoryCommit]| {
                history.iter().find(|c| c.head).map(|c| c.sha.clone())
            };
            let moved = head(&self.git_history) != head(&refs.history);
            self.git_sync = refs.sync.clone();
            self.git_history = refs.history.clone();
            self.changes_ui.invalidate_graph();
            // A commit or checkout: the lines blamed before may have moved.
            if moved {
                self.invalidate_blames(cx);
            }
        }
        // The regions showing git state follow the snapshot.
        self.workspace_state.update(cx, |cache, cx| {
            cache.cwd = cwd;
            cache.fingerprint = snapshot.fingerprint;
            cache.changes = snapshot.changes;
            if let Some(refs) = refs {
                cache.branches = refs.branches;
                cache.worktrees = refs.worktrees;
                cache.repo = refs.repo;
            }
            cx.notify();
        });
        self.refresh_branch_pr(cx);
    }

    /// The Changes panel follows the checkout `key`: its commit draft, the
    /// action in flight there, and what an action ended with while
    /// another checkout was shown.
    fn show_checkout(&mut self, key: String, cx: &mut Context<Self>) {
        if key != self.changes_ui.shown_key {
            let left = std::mem::replace(&mut self.changes_ui.shown_key, key.clone());
            let draft = self.changes_ui.drafts.remove(&key).unwrap_or_default();
            let typed = self.git_commit_input.read(cx).text().to_string();
            if typed != draft {
                self.git_commit_input
                    .update(cx, |input, cx| input.set_text(draft, cx));
            }
            if !left.is_empty() && !typed.is_empty() {
                self.changes_ui.drafts.insert(left, typed);
            }
            // Amending was the other checkout's HEAD.
            self.changes_ui.amend = None;
            if let Some(error) = self.changes_ui.missed_errors.remove(&key) {
                self.workspace_state.as_mut(cx).git_error = Some(error);
            }
            if let Some(status) = self.changes_ui.missed_status.remove(&key) {
                self.set_changes_status(status, cx);
            }
        }
        self.changes_ui.busy = self.changes_ui.running.get(&key).cloned();
    }

    /// Polls git every `GIT_POLL_INTERVAL` and refreshes when the repository
    /// changed outside BenCode (terminal commits, checkouts, agent edits).
    pub fn start_git_poll(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut idle_ticks = 0u32;
            loop {
                cx.background_executor().timer(GIT_POLL_INTERVAL).await;
                // Three git commands a tick: none while nobody can see the
                // result, fewer while the window is in the background. The
                // next tick after the window shows or focuses catches up.
                let Ok(cwd) = this.update(cx, |app, cx| {
                    let cache = app.workspace(cx);
                    if cache.hidden {
                        return None;
                    }
                    if app.alerts.window_active {
                        idle_ticks = 0;
                    } else {
                        idle_ticks += 1;
                        if !idle_ticks.is_multiple_of(GIT_POLL_INACTIVE_EVERY) {
                            return None;
                        }
                    }
                    Some(cache.cwd.clone())
                }) else {
                    return; // app dropped
                };
                let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()) else {
                    continue;
                };
                let probe = cwd.clone();
                let fingerprint = cx
                    .background_executor()
                    .spawn(async move { git::state_fingerprint(&probe) })
                    .await;
                let changed = this.update(cx, |app, cx| {
                    let same_dir = app.workspace(cx).cwd == cwd;
                    // A load in flight already reads the newer state;
                    // restarting it would keep a slow repo from landing.
                    let settled =
                        app.workspace(cx).loaded_generation == app.workspace(cx).generation;
                    if same_dir
                        && settled
                        && let Some(new) = fingerprint
                        && let Some(scope) = scope_for(app.workspace(cx).fingerprint, new)
                    {
                        app.refresh_workspace_scoped(scope, cx);
                    }
                });
                if changed.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Fetches the open directory's remote every `AUTO_FETCH_INTERVAL`, so
    /// new remote commits show as behind and offer Sync Changes.
    pub fn start_auto_fetch(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTO_FETCH_TICK).await;
                let fetched = this.update(cx, |app, cx| {
                    if !app.workspace(cx).hidden {
                        app.auto_fetch(AUTO_FETCH_INTERVAL, cx);
                    }
                });
                if fetched.is_err() {
                    return; // app dropped
                }
            }
        })
        .detach();
    }

    /// The window came back to the front: catch up on remote commits.
    pub fn auto_fetch_on_focus(&mut self, cx: &mut Context<Self>) {
        self.auto_fetch(FOCUS_FETCH_AGE, cx);
    }

    /// Fetches the open directory when its last fetch is older than
    /// `min_age`, then reloads the snapshot if a remote ref moved.
    fn auto_fetch(&mut self, min_age: Duration, cx: &mut Context<Self>) {
        let cwd = self.workspace(cx).cwd.clone();
        let fresh = self
            .workspace(cx)
            .fetched_at
            .get(&cwd)
            .is_some_and(|at| at.elapsed() < min_age);
        // A Pull / Push / Sync the user started already talks to the
        // remote, and two fetches would fight over the ref locks.
        if cwd.is_empty()
            || fresh
            || self.workspace(cx).fetching
            || self.git_sync.remote.is_none()
            || self.changes_ui.busy.is_some()
        {
            return;
        }
        self.workspace_state.as_mut(cx).fetching = true;
        // Stamped before it runs, so a failing remote waits a full period too.
        self.workspace_state
            .as_mut(cx)
            .fetched_at
            .insert(cwd.clone(), Instant::now());
        let fetch_cwd = cwd.clone();
        let task = cx
            .background_executor()
            .spawn(async move { git::sync::auto_fetch(&fetch_cwd) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |app, cx| {
                app.workspace_state.as_mut(cx).fetching = false;
                match result {
                    Ok(true) if app.workspace(cx).cwd == cwd => app.refresh_workspace(cx),
                    Ok(_) => {}
                    // Offline or signed out: expected, and nothing to show.
                    Err(err) => log::info!("auto-fetch in {cwd} failed: {err}"),
                }
            });
            if let Err(err) = landed {
                log::debug!("auto-fetch after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// A thread with no prompt yet shows the branch its checkout is on now,
    /// as the composer's branch chip acts on that checkout.
    fn follow_checkout_branch(&mut self, cwd: &str) {
        let branch = Some(self.git_status.branch.clone()).filter(|b| !b.is_empty());
        if branch.is_none() {
            return;
        }
        let drafts: Vec<String> = self
            .sessions
            .iter()
            .filter(|s| s.branch != branch && crate::app::same_project_path(s.work_dir(), cwd))
            .filter(|s| crate::app::tab_scope::is_blank_session(s, self.is_agent_running_in(&s.id)))
            .map(|s| s.id.clone())
            .collect();
        for id in drafts {
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) {
                session.branch = branch.clone();
            }
            self.persist_session(&id);
        }
    }

    /// A thread whose agent is running, or whose turn just ended, shows the
    /// branch its checkout is on now: the agent may have switched it.
    fn follow_agent_checkout(&mut self, cwd: &str, cx: &mut gpui::App) {
        let ended = self.workspace_mut(cx, |cache| std::mem::take(&mut cache.turn_ended));
        // A thread in another checkout waits for that checkout's snapshot.
        let elsewhere: HashSet<String> = (self.sessions.iter())
            .filter(|s| ended.contains(&s.id))
            .filter(|s| !crate::app::same_project_path(s.work_dir(), cwd))
            .map(|s| s.id.clone())
            .collect();
        if !elsewhere.is_empty() {
            self.workspace_mut(cx, |cache| cache.turn_ended.extend(elsewhere));
        }
        let branch = Some(self.git_status.branch.clone()).filter(|b| !b.is_empty());
        if branch.is_none() {
            return;
        }
        let moved: Vec<String> = self
            .sessions
            .iter()
            .filter(|s| s.branch != branch && !s.worktree_removed)
            .filter(|s| crate::app::same_project_path(s.work_dir(), cwd))
            .filter(|s| ended.contains(&s.id) || self.is_agent_running_in(&s.id))
            .map(|s| s.id.clone())
            .collect();
        for id in moved {
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) {
                session.branch = branch.clone();
            }
            self.persist_session(&id);
        }
    }

    /// The branch the composer shows for `session`: the one its checkout is
    /// on when that checkout is the one loaded, as the chip acts on it.
    pub fn composer_branch(
        &self,
        session: Option<&crate::db::SessionRow>,
        cx: &gpui::App,
    ) -> Option<String> {
        let live = Some(self.git_status.branch.clone()).filter(|b| !b.is_empty());
        match session {
            Some(s) if !crate::app::same_project_path(s.work_dir(), &self.workspace(cx).cwd) => {
                s.branch.clone().or(live)
            }
            Some(s) => live.or_else(|| s.branch.clone()),
            None => live,
        }
    }

    /// Refreshes only if the active thread points at a different directory.
    pub fn refresh_workspace_if_moved(&mut self, cx: &mut Context<Self>) {
        if self.workspace(cx).cwd != self.workspace_cwd() {
            self.refresh_workspace(cx);
        }
    }

    /// Checks out `target` off the UI thread (MonoCode `BranchPicker`).
    /// Local changes in the way open the "Uncommitted changes" dialog.
    pub fn switch_to_branch(
        &mut self,
        target: BranchTarget,
        stash_first: bool,
        cx: &mut Context<Self>,
    ) {
        self.blocked_branch_switch = None;
        let cwd = self.workspace_cwd();
        let job = target.clone();
        let task = cx.background_executor().spawn(async move {
            if stash_first {
                git::stash_changes(&cwd, &format!("BenCode: switch to {}", job.label()))
                    .map_err(git::SwitchError::Failed)?;
            }
            match &job {
                BranchTarget::Existing(branch) => git::switch_branch(&cwd, branch),
                BranchTarget::New(name) => git::create_branch(&cwd, name),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let updated = this.update(cx, |app, cx| {
                match result {
                    Ok(name) => {
                        app.workspace_state.as_mut(cx).git_error = None;
                        if let Some(session) = app.selected_session_mut() {
                            session.branch = Some(name);
                        }
                        app.finish_branch_switch(None, cx);
                    }
                    Err(git::SwitchError::BlockedByChanges) => {
                        // MonoCode trades the popover for the dialog.
                        app.close_branch_picker(false, cx);
                        app.blocked_branch_switch = Some(target);
                    }
                    Err(git::SwitchError::CheckedOutInWorktree(tree)) => {
                        app.workspace_state.as_mut(cx).git_error = None;
                        app.finish_branch_switch(None, cx);
                        app.select_worktree_path(&tree.path, tree.branch, cx);
                    }
                    Err(git::SwitchError::Failed(err)) => {
                        log::error!("branch switch failed: {err:#}");
                        // Shown in the popover when the switch came from it.
                        if !app.finish_branch_switch(Some(format!("{err:#}")), cx) {
                            app.workspace_state.as_mut(cx).git_error =
                                Some(crate::ui::git_changes_panel::GitError::new(
                                    "Couldn't switch branch",
                                    format!("{err:#}"),
                                ));
                        }
                    }
                }
                app.refresh_workspace(cx);
                cx.notify();
            });
            if let Err(err) = updated {
                log::debug!("branch switch finished after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// MonoCode's `SwitchBranchDialog`: Cancel or Stash & switch.
    pub fn render_branch_switch_confirm(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        use bencode_ui::overlays::ConfirmDialog;
        use gpui::IntoElement;
        let target = self.blocked_branch_switch.clone()?;
        let cancel = crate::ui::app_callback::app_callback(cx, |this, cx| {
            this.blocked_branch_switch = None;
            cx.notify();
        });
        let label = target.label().to_string();
        let stash = crate::ui::app_callback::app_callback(cx, move |this, cx| {
            this.switch_to_branch(target.clone(), true, cx)
        });
        Some(
            ConfirmDialog::new(
                "branch-switch-blocked",
                "Uncommitted changes",
                format!("Your local changes would be overwritten by switching to {label}. Stash them and switch?"),
                cancel,
            )
            .confirm("Stash & switch")
            .on_confirm(stash)
            .into_any_element(),
        )
    }
}

/// What the branch picker asked for.
#[derive(Clone, Debug)]
pub enum BranchTarget {
    Existing(git::Branch),
    New(String),
}

impl BranchTarget {
    pub fn label(&self) -> &str {
        match self {
            Self::Existing(branch) => &branch.name,
            Self::New(name) => name,
        }
    }
}

fn can_read_sync_info(cwd: &str) -> bool {
    !crate::remote::missing_here(cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingerprint(refs: u64, paths: u64, tree: u64) -> git::StateFingerprint {
        git::StateFingerprint { refs, paths, tree }
    }

    #[test]
    fn a_first_poll_reloads_everything() {
        assert_eq!(
            scope_for(None, fingerprint(1, 1, 1)),
            Some(RefreshScope::FULL)
        );
    }

    #[test]
    fn moved_refs_reload_everything() {
        let old = Some(fingerprint(1, 1, 1));
        assert_eq!(
            scope_for(old, fingerprint(2, 2, 2)),
            Some(RefreshScope::FULL)
        );
        assert_eq!(
            scope_for(old, fingerprint(2, 1, 1)),
            Some(RefreshScope::FULL)
        );
    }

    #[test]
    fn a_new_or_removed_path_reindexes_files_only() {
        let scope = scope_for(Some(fingerprint(1, 1, 1)), fingerprint(1, 2, 2));
        assert_eq!(
            scope,
            Some(RefreshScope {
                refs: false,
                file_index: true
            })
        );
    }

    #[test]
    fn a_content_change_reads_the_status_only() {
        let scope = scope_for(Some(fingerprint(1, 1, 1)), fingerprint(1, 1, 2));
        assert_eq!(
            scope,
            Some(RefreshScope {
                refs: false,
                file_index: false
            })
        );
    }

    #[test]
    fn an_unchanged_repository_reloads_nothing() {
        assert_eq!(
            scope_for(Some(fingerprint(1, 1, 1)), fingerprint(1, 1, 1)),
            None
        );
    }

    #[test]
    fn remote_paths_attempt_sync_info_read() {
        assert!(can_read_sync_info("remote://box/repo"));
        assert!(!can_read_sync_info("/definitely-missing-bencode-path"));
    }

    #[test]
    fn cached_diff_stats_uses_combined_head_changes() {
        let mut cache = WorkspaceCache::default();
        let staged_change = git::GitFileChange {
            path: "a.rs".into(),
            status: git::GitFileStatus::Modified,
            additions: 1,
            deletions: 1,
        };
        cache.record_snapshot(
            "/repo".into(),
            Snapshot {
                status: git::GitDetailedStatus {
                    staged: vec![staged_change.clone()],
                    unstaged: vec![staged_change],
                    ..Default::default()
                },
                changes: Vec::new(),
                ..Default::default()
            },
        );
        assert_eq!(cache.cached_diff_stats("/repo"), Some((0, 0)));
    }

    #[test]
    fn merge_worktree_statuses_keeps_newer_list_membership() {
        let wt = |path: &str, head: &str, dirty: Option<bool>| git::Worktree {
            path: path.into(),
            head: head.into(),
            branch: Some("main".into()),
            is_main: path == "/main",
            locked: false,
            prunable: false,
            missing: false,
            dirty,
            unpushed: None,
            status_error: None,
        };
        let mut current = vec![wt("/main", "aaa", None), wt("/added", "bbb", None)];
        let stale_filled = vec![
            git::Worktree {
                dirty: Some(true),
                unpushed: Some(2),
                ..wt("/main", "aaa", Some(true))
            },
            wt("/removed", "ccc", Some(false)),
            git::Worktree {
                dirty: Some(true),
                ..wt("/added", "old_head", Some(true))
            },
        ];
        merge_worktree_statuses(&mut current, &stale_filled);
        assert_eq!(current.len(), 2);
        assert_eq!(current[0].dirty, Some(true));
        assert_eq!(current[0].unpushed, Some(2));
        assert_eq!(current[1].path, "/added");
        assert_eq!(current[1].dirty, None);
    }

    #[test]
    fn status_only_refresh_does_not_drop_in_flight_worktree_statuses() {
        let wt =
            |path: &str, head: &str, dirty: Option<bool>, unpushed: Option<u64>| git::Worktree {
                path: path.into(),
                head: head.into(),
                branch: Some("main".into()),
                is_main: path == "/main",
                locked: false,
                prunable: false,
                missing: false,
                dirty,
                unpushed,
                status_error: None,
            };
        let mut cache = WorkspaceCache {
            cwd: "/main".into(),
            worktrees: vec![wt("/main", "aaa", None, None)],
            ..Default::default()
        };
        let full_snap = Snapshot {
            refs: RefsState {
                worktrees: vec![wt("/main", "aaa", None, None)],
                ..Default::default()
            },
            ..Default::default()
        };
        let wt_gen = cache.record_loaded_snapshot("/main".into(), full_snap.clone(), 1, true);

        // Status-only refresh lands while `wt_task` is still running (`refs_reloaded == false`).
        let status_gen = cache.record_loaded_snapshot("/main".into(), full_snap, 2, false);
        assert_eq!(status_gen, wt_gen);

        let filled = vec![wt("/main", "aaa", Some(true), Some(3))];
        assert!(cache.apply_worktree_statuses("/main", wt_gen, &filled));
        assert_eq!(cache.worktrees[0].dirty, Some(true));
        assert_eq!(cache.worktrees[0].unpushed, Some(3));
        assert_eq!(cache.snapshots["/main"].refs.worktrees[0].dirty, Some(true));

        // A later full refs reload invalidates the old `wt_task`.
        let next_full = Snapshot {
            refs: RefsState {
                worktrees: vec![wt("/main", "bbb", None, None)],
                ..Default::default()
            },
            ..Default::default()
        };
        let next_gen = cache.record_loaded_snapshot("/main".into(), next_full, 3, true);
        assert_ne!(next_gen, wt_gen);
        assert!(!cache.apply_worktree_statuses("/main", wt_gen, &filled));
    }

    #[test]
    fn status_only_refresh_after_worktree_fill_preserves_cached_statuses() {
        let wt = |dirty: Option<bool>, unpushed: Option<u64>| git::Worktree {
            path: "/main".into(),
            head: "aaa".into(),
            branch: Some("main".into()),
            is_main: true,
            locked: false,
            prunable: false,
            missing: false,
            dirty,
            unpushed,
            status_error: None,
        };
        let mut cache = WorkspaceCache {
            cwd: "/main".into(),
            worktrees: vec![wt(None, None)],
            ..Default::default()
        };
        let unfilled = Snapshot {
            refs: RefsState {
                worktrees: vec![wt(None, None)],
                ..Default::default()
            },
            ..Default::default()
        };
        let wt_gen = cache.record_loaded_snapshot("/main".into(), unfilled.clone(), 1, true);
        let filled = vec![wt(Some(true), Some(1))];
        assert!(cache.apply_worktree_statuses("/main", wt_gen, &filled));

        // Status-only refresh cloned refs before `wt_task` finished and lands afterwards.
        cache.record_loaded_snapshot("/main".into(), unfilled, 2, false);
        assert_eq!(cache.snapshots["/main"].refs.worktrees[0].dirty, Some(true));
        assert_eq!(cache.snapshots["/main"].refs.worktrees[0].unpushed, Some(1));
    }
}
