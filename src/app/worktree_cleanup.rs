//! Settings › Worktrees › Clean up (BenCode's own; MonoCode deletes one
//! worktree at a time): removes the worktrees agents made and nobody has
//! worked in lately, in one confirmation instead of a dialog per folder.
//!
//! An agent's worktree is one on a temporary branch, `mc/` and eight
//! letters or digits (`temporary_branch_name`: a thread's "New worktree",
//! an automation's run, a Bot's session, a race's entrant). One is old
//! when nothing has happened in it for the chosen number of days: no
//! thread, no commit, no change to its folder. Uncommitted work is never
//! discarded: such a worktree is listed and skipped, and the removal itself
//! is git's without `--force`, which refuses changes made since the list
//! was read. Each removal goes through the deletion journal
//! (`execute_detached_worktree_removal`), one after another as git locks
//! the repository: threads are kept and detached, branches and commits
//! stay. A ticked worktree whose folder is gone leaves git's list alone.

use std::collections::{HashSet, VecDeque};

use anyhow::Result;
use gpui::Context;

use crate::app::worktree_lifecycle::{
    DetachedWorktreeOutcome, DetachedWorktreeRemoval, worktree_session_ids,
};
use crate::app::{BenCodeApp, is_path_in_project, now_ms};
use crate::git::Worktree;
use crate::ui::settings_modal::SettingsTab;

/// The "Not used for" choices, in days.
pub const AGE_CHOICES: [u32; 3] = [1, 7, 30];
const DEFAULT_AGE_DAYS: u32 = 7;
const DAY_MS: i64 = 86_400_000;

/// A branch an agent's worktree was made on: `mc/` and eight lowercase
/// letters or digits.
pub fn is_agent_branch(branch: &str) -> bool {
    branch.strip_prefix("mc/").is_some_and(|token| {
        token.len() == 8
            && token
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
    })
}

/// Why an old agent worktree is left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Uncommitted or untracked changes, which removal would discard.
    Changes,
    /// Its status could not be read, so it may hold changes.
    Unchecked,
    Locked,
    /// A file, terminal or running agent is in it.
    InUse,
}

impl Skip {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Changes => "Uncommitted changes",
            Self::Unchecked => "Status unavailable",
            Self::Locked => "Locked",
            Self::InUse => "In use",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// `git worktree remove`.
    Remove,
    /// Its folder is gone: only git's record of it goes.
    Prune,
    Skip(Skip),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: String,
    pub branch: String,
    /// When it was last worked in (ms), if known.
    pub last_active: Option<i64>,
    pub verdict: Verdict,
}

/// What the cleanup would touch, oldest first, and how many agent
/// worktrees it leaves because they were used recently.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Survey {
    pub candidates: Vec<Candidate>,
    pub recent: usize,
}

/// The project's agent worktrees not worked in for `max_age_days`, and
/// those whose folder is gone. A worktree whose last use is unknown (one
/// on a machine no thread used) is left out.
pub fn survey(
    trees: &[Worktree],
    last_active: impl Fn(&str) -> Option<i64>,
    now: i64,
    max_age_days: u32,
) -> Survey {
    let cutoff = now - i64::from(max_age_days) * DAY_MS;
    let mut survey = Survey::default();
    for tree in trees.iter().filter(|t| !t.is_main) {
        let Some(branch) = tree.branch.as_deref().filter(|b| is_agent_branch(b)) else {
            continue;
        };
        let last = last_active(&tree.path);
        let verdict = if tree.missing {
            Verdict::Prune
        } else if last.is_none_or(|at| at > cutoff) {
            if last.is_some() {
                survey.recent += 1;
            }
            continue;
        } else if tree.locked {
            Verdict::Skip(Skip::Locked)
        } else {
            match tree.dirty {
                Some(false) => Verdict::Remove,
                Some(true) => Verdict::Skip(Skip::Changes),
                None => Verdict::Skip(Skip::Unchecked),
            }
        };
        survey.candidates.push(Candidate {
            path: tree.path.clone(),
            branch: branch.to_string(),
            last_active: last,
            verdict,
        });
    }
    survey
        .candidates
        .sort_by_key(|c| c.last_active.unwrap_or(i64::MIN));
    survey
}

/// The open "Clean up worktrees" dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct WorktreeCleanup {
    pub max_age_days: u32,
    /// Candidates the user unticked.
    pub unchecked: HashSet<String>,
    pub run: Option<CleanupRun>,
    /// What failed in the last run.
    pub errors: Vec<String>,
}

impl Default for WorktreeCleanup {
    fn default() -> Self {
        Self {
            max_age_days: DEFAULT_AGE_DAYS,
            unchecked: HashSet::new(),
            run: None,
            errors: Vec::new(),
        }
    }
}

/// A cleanup under way: the worktrees still to remove, one at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct CleanupRun {
    project: String,
    main: String,
    queue: VecDeque<String>,
    pub done: usize,
    pub total: usize,
}

/// The ticked candidates the cleanup removes (and drops from git's list
/// when their folder is gone), oldest first.
pub fn picks(survey: &Survey, unchecked: &HashSet<String>) -> Vec<String> {
    survey
        .candidates
        .iter()
        .filter(|c| matches!(c.verdict, Verdict::Remove | Verdict::Prune))
        .filter(|c| !unchecked.contains(&c.path))
        .map(|c| c.path.clone())
        .collect()
}

impl BenCodeApp {
    /// The page's survey, with what is in use here skipped; `None` until
    /// the page's list has loaded.
    pub fn worktree_cleanup_survey(&self, cx: &gpui::App) -> Option<Survey> {
        let cleanup = self.worktree_cleanup.as_ref()?;
        let page = &self.worktrees_page;
        let trees = page.trees.as_ref()?;
        let live = |path: &str| {
            (self.sessions.iter())
                .filter(|s| !s.worktree_removed)
                .filter(|s| {
                    let dir = s.worktree_cwd.as_deref().filter(|w| !w.is_empty());
                    is_path_in_project(dir.unwrap_or(&s.cwd), path)
                })
                .map(|s| s.updated_at)
                .max()
        };
        // `None` sorts below any time, so either one wins.
        let last_active = |path: &str| page.stored_activity.get(path).copied().max(live(path));
        let mut survey = survey(trees, last_active, now_ms(), cleanup.max_age_days);
        for candidate in &mut survey.candidates {
            if candidate.verdict == Verdict::Remove && self.worktree_busy(&candidate.path, cx) {
                candidate.verdict = Verdict::Skip(Skip::InUse);
            }
        }
        Some(survey)
    }

    /// A file or terminal is open in the worktree, or an agent runs there.
    fn worktree_busy(&self, path: &str, cx: &gpui::App) -> bool {
        let stored = self.worktrees_page.stored(path);
        self.worktree_in_use(path, cx)
            || worktree_session_ids(path, stored, &self.sessions)
                .iter()
                .any(|id| self.is_agent_running_in(id))
    }

    /// Settings › Worktrees' Clean up, or the command: opens the page on
    /// the open project if it is not showing, then the dialog.
    pub fn open_worktree_cleanup(&mut self, cx: &mut Context<Self>) {
        if self.worktree_cleanup.is_some() {
            return;
        }
        if !self.settings_open || self.settings_tab != SettingsTab::Worktrees {
            self.open_settings_tab(SettingsTab::Worktrees, cx);
        }
        self.worktree_cleanup = Some(WorktreeCleanup::default());
        cx.notify();
    }

    pub fn close_worktree_cleanup(&mut self, cx: &mut Context<Self>) {
        if self
            .worktree_cleanup
            .as_ref()
            .is_some_and(|c| c.run.is_some())
        {
            return;
        }
        self.worktree_cleanup = None;
        cx.notify();
    }

    pub fn set_worktree_cleanup_age(&mut self, days: u32, cx: &mut Context<Self>) {
        if let Some(cleanup) = self.worktree_cleanup.as_mut().filter(|c| c.run.is_none()) {
            cleanup.max_age_days = days;
            cx.notify();
        }
    }

    pub fn tick_worktree_cleanup(&mut self, path: &str, on: bool, cx: &mut Context<Self>) {
        if let Some(cleanup) = self.worktree_cleanup.as_mut().filter(|c| c.run.is_none()) {
            if on {
                cleanup.unchecked.remove(path);
            } else {
                cleanup.unchecked.insert(path.to_string());
            }
            cx.notify();
        }
    }

    /// The dialog's Remove: starts removing the ticked worktrees.
    pub fn confirm_worktree_cleanup(&mut self, cx: &mut Context<Self>) {
        let (Some(cleanup), Some(survey)) =
            (&self.worktree_cleanup, self.worktree_cleanup_survey(cx))
        else {
            return;
        };
        let remove = picks(&survey, &cleanup.unchecked);
        let page = &self.worktrees_page;
        let Some(main) = page.main().map(|t| t.path.clone()) else {
            return;
        };
        if remove.is_empty() || page.refreshing_after_failure {
            return;
        }
        let project = page.project.clone();
        let Some(cleanup) = self.worktree_cleanup.as_mut().filter(|c| c.run.is_none()) else {
            return;
        };
        log::info!("worktree cleanup of {project}: removing {}", remove.len());
        cleanup.errors.clear();
        cleanup.run = Some(CleanupRun {
            project,
            main,
            total: remove.len(),
            queue: remove.into(),
            done: 0,
        });
        cx.notify();
        self.clean_next_worktree(cx);
    }

    /// Whether a cleanup is removing worktrees now.
    pub fn worktree_cleanup_running(&self) -> bool {
        self.worktree_cleanup
            .as_ref()
            .is_some_and(|c| c.run.is_some())
    }

    fn cleanup_run(&mut self) -> Option<&mut CleanupRun> {
        self.worktree_cleanup.as_mut()?.run.as_mut()
    }

    fn cleanup_failed(&mut self, path: &str, message: String) {
        log::warn!("worktree cleanup {path}: {message}");
        if let Some(cleanup) = self.worktree_cleanup.as_mut() {
            let name = std::path::Path::new(path)
                .file_name()
                .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
            cleanup.errors.push(format!("{name}: {message}"));
        }
    }

    /// Removes the next worktree in the queue, as the "Delete worktree?"
    /// dialog does with its sessions kept; then prunes and finishes.
    fn clean_next_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.cleanup_run() else {
            return;
        };
        let Some(path) = run.queue.pop_front() else {
            return self.finish_worktree_cleanup(cx);
        };
        let (project, main) = (run.project.clone(), run.main.clone());
        if self.worktree_busy(&path, cx) {
            self.cleanup_failed(&path, "in use".into());
            return self.clean_next_worktree(cx);
        }
        let listed = path.clone();
        self.db_then(
            cx,
            move |db| db.session_ids_in_worktree(&listed),
            move |this, stored, cx| this.detach_cleaned_worktree(path, project, main, stored, cx),
        );
    }

    /// With the threads the database places in `path`: the journal entry
    /// that detaches them, then the removal.
    /// The run's project and main checkout travel with it, never read back
    /// from the dialog.
    fn detach_cleaned_worktree(
        &mut self,
        path: String,
        project: String,
        main: String,
        stored: Result<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        if self.cleanup_run().is_none() {
            return;
        }
        let ids = match stored {
            Ok(stored) => worktree_session_ids(&path, &stored, &self.sessions),
            Err(err) => {
                self.cleanup_failed(&path, format!("{err:#}"));
                return self.clean_next_worktree(cx);
            }
        };
        if ids.iter().any(|id| self.is_agent_running_in(id)) {
            self.cleanup_failed(&path, "an agent is running in it".into());
            return self.clean_next_worktree(cx);
        }
        let job = {
            let (path, main, ids) = (path.clone(), main.clone(), ids.clone());
            move |db: &crate::db::AppDb| db.prepare_worktree_removal(&path, &main, &ids)
        };
        self.db_then(cx, job, move |this, journal, cx| {
            let journal = match journal {
                Ok(journal) => journal,
                Err(err) => {
                    this.cleanup_failed(&path, format!("{err:#}"));
                    return this.clean_next_worktree(cx);
                }
            };
            let (removed, removed_main) = (path.clone(), main.clone());
            this.execute_detached_worktree_removal(
                DetachedWorktreeRemoval {
                    path,
                    main,
                    project,
                    kept: ids,
                    journal,
                    only_clean: true,
                    cleanup_label: "worktree cleanup journal (retries on restart)",
                    warn_prefix: "clean up worktree",
                },
                move |this, outcome, cx| {
                    match outcome {
                        DetachedWorktreeOutcome::Removed => {
                            if let Some(run) = this.cleanup_run() {
                                run.done += 1;
                            }
                            this.worktree_deleted(&removed, &removed_main, cx);
                        }
                        DetachedWorktreeOutcome::Kept {
                            remove_error,
                            restore_error,
                        } => {
                            let message = match restore_error {
                                Some(restore) => format!(
                                    "{remove_error}. Its threads stay detached until recovery on restart: {restore}"
                                ),
                                None => remove_error,
                            };
                            this.cleanup_failed(&removed, message);
                            this.sync_prompt_placeholder(cx);
                        }
                    }
                    cx.notify();
                    this.clean_next_worktree(cx);
                },
                cx,
            );
        });
    }

    /// The queue is empty: closes the dialog, or keeps it open on what
    /// failed.
    fn finish_worktree_cleanup(&mut self, cx: &mut Context<Self>) {
        let Some(cleanup) = self.worktree_cleanup.as_mut() else {
            return;
        };
        cleanup.run = None;
        if cleanup.errors.is_empty() {
            self.worktree_cleanup = None;
        }
        self.load_worktrees_page(cx);
        self.refresh_workspace(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 100 * DAY_MS;

    fn tree(path: &str, branch: &str) -> Worktree {
        Worktree {
            path: path.into(),
            branch: Some(branch.into()),
            head: "0123456789abcdef".into(),
            dirty: Some(false),
            ..Default::default()
        }
    }

    #[test]
    fn agent_branches_are_mc_and_eight_characters() {
        assert!(is_agent_branch("mc/a1b2c3d4"));
        assert!(!is_agent_branch("mc/a1b2c3d"));
        assert!(!is_agent_branch("mc/A1B2C3D4"));
        assert!(!is_agent_branch("mc/feature-login"));
        assert!(!is_agent_branch("feature/a1b2c3d4"));
    }

    #[test]
    fn survey_takes_old_agent_worktrees_and_skips_unsafe_ones() {
        let main = Worktree {
            is_main: true,
            ..tree("/p", "main")
        };
        let trees = vec![
            main,
            tree("/w/old", "mc/aaaaaaaa"),
            tree("/w/recent", "mc/bbbbbbbb"),
            tree("/w/mine", "feature"),
            Worktree {
                dirty: Some(true),
                ..tree("/w/dirty", "mc/cccccccc")
            },
            Worktree {
                dirty: None,
                ..tree("/w/unknown", "mc/dddddddd")
            },
            Worktree {
                locked: true,
                ..tree("/w/locked", "mc/eeeeeeee")
            },
            Worktree {
                missing: true,
                dirty: None,
                ..tree("/w/gone", "mc/ffffffff")
            },
            tree("/w/unseen", "mc/gggggggg"),
        ];
        let last = |path: &str| match path {
            "/w/recent" => Some(NOW - DAY_MS),
            "/w/unseen" | "/w/gone" => None,
            "/w/old" => Some(NOW - 20 * DAY_MS),
            _ => Some(NOW - 10 * DAY_MS),
        };

        let survey = survey(&trees, last, NOW, 7);

        let verdicts: Vec<_> = (survey.candidates.iter())
            .map(|c| (c.path.as_str(), c.verdict))
            .collect();
        assert_eq!(
            verdicts,
            [
                ("/w/gone", Verdict::Prune),
                ("/w/old", Verdict::Remove),
                ("/w/dirty", Verdict::Skip(Skip::Changes)),
                ("/w/unknown", Verdict::Skip(Skip::Unchecked)),
                ("/w/locked", Verdict::Skip(Skip::Locked)),
            ]
        );
        assert_eq!(survey.recent, 1);
    }

    #[test]
    fn only_ticked_removals_and_vanished_folders_are_picked() {
        let candidate = |path: &str, verdict| Candidate {
            path: path.into(),
            branch: "mc/aaaaaaaa".into(),
            last_active: None,
            verdict,
        };
        let survey = Survey {
            candidates: vec![
                candidate("/w/gone", Verdict::Prune),
                candidate("/w/gone-unticked", Verdict::Prune),
                candidate("/w/old", Verdict::Remove),
                candidate("/w/dirty", Verdict::Skip(Skip::Changes)),
            ],
            recent: 0,
        };
        let unchecked = HashSet::from(["/w/gone-unticked".to_string()]);
        assert_eq!(picks(&survey, &unchecked), ["/w/gone", "/w/old"]);
    }

    #[test]
    fn a_shorter_age_takes_more() {
        let trees = vec![tree("/w/a", "mc/aaaaaaaa")];
        let last = |_: &str| Some(NOW - 3 * DAY_MS);
        assert!(survey(&trees, last, NOW, 7).candidates.is_empty());
        assert_eq!(survey(&trees, last, NOW, 1).candidates.len(), 1);
    }
}
