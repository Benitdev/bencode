//! Keeping a race's entrant: its branch merged into the race's base branch
//! (`git::race::keep`, which refuses before changing anything when the
//! project is elsewhere or has changes of its own), the race marked, and,
//! when asked, the other entrants' worktrees removed the way Settings ›
//! Worktrees removes one: their threads detached through the removal
//! journal first, restored if git fails. Their branches stay.

use gpui::Context;
use serde_json::{Map, Value, json};

use crate::app::BenCodeApp;
use crate::app::app_calls::Caller;
use crate::app::worktree_lifecycle::{detach_session, restore_session, worktree_session_ids};
use crate::app_cli::input::{flag, required};
use crate::app_cli::server::AppCall;
use crate::db::SessionRow;

type KeepDone = Box<dyn FnOnce(&mut BenCodeApp, Result<Value, String>, &mut Context<BenCodeApp>)>;

impl BenCodeApp {
    /// `sessions.keep`: what the user agreed to in the Bot's chat.
    pub(super) fn keep_race_call(
        &mut self,
        caller: Caller,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let checked = (|| {
            if !caller.own {
                return Err("Only a bot's own conversation can keep a race's entrant".to_string());
            }
            let race = required(input.get("raceId"), "raceId", 256)?;
            let session = required(input.get("sessionId"), "sessionId", 256)?;
            let remove_others = flag(input.get("removeOthers"), "removeOthers", false)?;
            let projects = self
                .bot(&caller.bot)
                .map(|bot| bot.projects.clone())
                .unwrap_or_default();
            let known = self
                .races
                .book
                .get(&race)
                .ok_or("No race has that raceId")?;
            if input.contains_key("project")
                && !crate::app::same_project_path(
                    &self.require_project(&caller, &input)?,
                    &known.project,
                )
            {
                return Err("That race is in another project".to_string());
            }
            if known.kept.as_deref() == Some(session.as_str()) {
                return Ok(None);
            }
            if !projects
                .iter()
                .any(|p| crate::app::same_project_path(p, &known.project))
            {
                return Err("That race is not in one of your projects".to_string());
            }
            Ok(Some((race, session, remove_others)))
        })();
        let (race, session, remove_others) = match checked {
            Ok(Some(checked)) => checked,
            // A retry of a Keep that went through.
            Ok(None) => {
                let race = input.get("raceId").cloned().unwrap_or_default();
                let session = input.get("sessionId").cloned().unwrap_or_default();
                return call.answer(json!({
                    "raceId": race,
                    "sessionId": session,
                    "kept": true,
                    "alreadyKept": true,
                }));
            }
            Err(error) => return call.fail(error, true),
        };
        self.keep_entrant(
            &race,
            &session,
            remove_others,
            Box::new(move |_, result, _| match result {
                Ok(value) => call.answer(value),
                Err(error) => call.fail(error, true),
            }),
            cx,
        );
    }

    /// The race view's Keep, once confirmed.
    pub(crate) fn confirm_race_keep(&mut self, race: &str, session: &str, cx: &mut Context<Self>) {
        self.races.confirm_keep = None;
        let remove_others = self.races.remove_others;
        self.keep_entrant(race, session, remove_others, Box::new(|_, _, _| {}), cx);
    }

    /// Merges entrant `session` of `race` into the race's base branch;
    /// `done` hears how it went, the race view shows it.
    fn keep_entrant(
        &mut self,
        race_id: &str,
        session: &str,
        remove_others: bool,
        done: KeepDone,
        cx: &mut Context<Self>,
    ) {
        let planned = (|| {
            let race = self
                .races
                .book
                .get(race_id)
                .cloned()
                .ok_or("No race has that raceId")?;
            let entrant = race
                .entrant(session)
                .cloned()
                .ok_or("That session is not an entrant of this race")?;
            match race.kept.as_deref() {
                Some(kept) if kept == session => {
                    return Err(format!("{session} is already kept"));
                }
                Some(kept) => return Err(format!("This race already kept {kept}")),
                None => {}
            }
            if self.races.keeping.contains(race_id) {
                return Err("A Keep of this race is already running".to_string());
            }
            if self.is_agent_running_in(session) {
                return Err("That entrant is still working; wait for it or stop it first".into());
            }
            let (worktree, branch) = self
                .entrant_checkout(&entrant)
                .ok_or("That entrant has no worktree left to keep")?;
            Ok((race, entrant, worktree, branch))
        })();
        let (race, entrant, worktree, branch) = match planned {
            Ok(plan) => plan,
            Err(error) => {
                self.races
                    .notices
                    .insert(race_id.to_string(), Err(error.clone()));
                self.redraw_regions(&[crate::ui::region::Region::FilePane], cx);
                return done(self, Err(error), cx);
            }
        };
        self.races.keeping.insert(race.id.clone());
        self.races.notices.remove(&race.id);
        let message = format!(
            "Race: {}\n\nKept {} ({}) from a race of {} entrants.",
            race.headline(),
            crate::harness::catalog::display_label(&entrant.harness, &entrant.model),
            entrant.harness,
            race.entrants.len()
        );
        let task = {
            let (project, base, branch) = (
                race.project.clone(),
                race.base_branch.clone(),
                branch.clone(),
            );
            cx.background_executor().spawn(async move {
                crate::git::race::keep(&project, &worktree, &branch, base.as_deref(), &message)
            })
        };
        let session = session.to_string();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| {
                this.races.keeping.remove(&race.id);
                let outcome = match result {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        let error = format!("{err:#}");
                        log::warn!("race keep {}: {error}", race.id);
                        this.races
                            .notices
                            .insert(race.id.clone(), Err(error.clone()));
                        cx.notify();
                        return done(this, Err(error), cx);
                    }
                };
                if let Some(kept) = this.races.book.get_mut(&race.id) {
                    kept.kept = Some(session.clone());
                }
                this.save_races(cx);
                let removing = if remove_others {
                    this.clear_other_entrants(&race.id, &session, cx)
                } else {
                    Vec::new()
                };
                let base = race.base_branch.clone().unwrap_or_default();
                let mut said = format!(
                    "Kept {branch} on {base}{}{}.",
                    if outcome.fast_forward {
                        " (fast-forward)"
                    } else {
                        " with a merge commit"
                    },
                    if outcome.committed {
                        ", its uncommitted work committed first"
                    } else {
                        ""
                    }
                );
                if !removing.is_empty() {
                    said.push_str(&format!(
                        " Removing {} other worktree{}.",
                        removing.len(),
                        if removing.len() == 1 { "" } else { "s" }
                    ));
                }
                this.races.notices.insert(race.id.clone(), Ok(said));
                this.refresh_workspace(cx);
                cx.notify();
                let value = json!({
                    "raceId": race.id,
                    "sessionId": session,
                    "kept": true,
                    "branch": branch,
                    "baseBranch": race.base_branch,
                    "fastForward": outcome.fast_forward,
                    "committedUncommittedWork": outcome.committed,
                    "removingWorktrees": removing,
                });
                done(this, Ok(value), cx);
            });
            if let Err(err) = landed {
                log::debug!("race keep after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Starts removing every other entrant's worktree, stopping its agent
    /// first; returns the worktrees being removed.
    fn clear_other_entrants(
        &mut self,
        race_id: &str,
        kept: &str,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        let Some(race) = self.races.book.get(race_id).cloned() else {
            return Vec::new();
        };
        let mut removing = Vec::new();
        for entrant in race.entrants.iter().filter(|e| e.session_id != kept) {
            let Some((worktree, _)) = self.entrant_checkout(entrant) else {
                continue;
            };
            if crate::app::same_project_path(&worktree, &race.project) {
                continue;
            }
            if self.worktree_in_use(&worktree, cx) {
                self.race_cleanup_failed(
                    race_id,
                    format!("{worktree} was kept: close its files and terminals, then remove it in Settings › Worktrees."),
                    cx,
                );
                continue;
            }
            self.stop_agent(&entrant.session_id, cx);
            self.remove_race_worktree(race_id, &race.project, &worktree, cx);
            removing.push(worktree);
        }
        removing
    }

    fn race_cleanup_failed(&mut self, race_id: &str, message: String, cx: &mut Context<Self>) {
        log::warn!("race cleanup: {message}");
        let notice = match self.races.notices.remove(race_id) {
            Some(Ok(said)) => Ok(format!("{said} {message}")),
            _ => Ok(message),
        };
        self.races.notices.insert(race_id.to_string(), notice);
        cx.notify();
    }

    /// Settings › Worktrees' deletion without its dialog: the threads in
    /// `path` detached through the journal, then `git worktree remove
    /// --force`; a failure restores them.
    fn remove_race_worktree(
        &mut self,
        race_id: &str,
        project: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let (race_id, project, path) = (race_id.to_string(), project.to_string(), path.to_string());
        let main = {
            let project = project.clone();
            cx.background_executor().spawn(async move {
                crate::git::worktrees::list_worktrees(&project).map(|trees| {
                    trees
                        .into_iter()
                        .find(|t| t.is_main)
                        .map_or(project.clone(), |t| t.path)
                })
            })
        };
        cx.spawn(async move |this, cx| {
            let main = match main.await {
                Ok(main) => main,
                Err(err) => {
                    let failed = this.update(cx, |this, cx| {
                        this.race_cleanup_failed(&race_id, format!("{path} was kept: {err:#}"), cx)
                    });
                    if let Err(err) = failed {
                        log::debug!("race cleanup after app drop: {err:#}");
                    }
                    return;
                }
            };
            let landed = this.update(cx, |this, cx| {
                let listed = path.clone();
                this.db_then(
                    cx,
                    move |db| db.session_ids_in_worktree(&listed),
                    move |this, stored, cx| {
                        let stored = match stored {
                            Ok(ids) => ids,
                            Err(err) => {
                                return this.race_cleanup_failed(
                                    &race_id,
                                    format!("{path} was kept: {err:#}"),
                                    cx,
                                );
                            }
                        };
                        let ids = worktree_session_ids(&path, &stored, &this.sessions);
                        if ids.iter().any(|id| this.is_agent_running_in(id)) {
                            return this.race_cleanup_failed(
                                &race_id,
                                format!("{path} was kept: an agent still works there."),
                                cx,
                            );
                        }
                        let job = {
                            let (path, main, ids) = (path.clone(), main.clone(), ids.clone());
                            move |db: &crate::db::AppDb| {
                                db.prepare_worktree_removal(&path, &main, &ids)
                            }
                        };
                        this.db_then(cx, job, move |this, journal, cx| match journal {
                            Ok(journal) => this.remove_detached_race_worktree(
                                race_id, project, path, main, ids, journal, cx,
                            ),
                            Err(err) => this.race_cleanup_failed(
                                &race_id,
                                format!("{path} was kept: {err:#}"),
                                cx,
                            ),
                        });
                    },
                );
            });
            if let Err(err) = landed {
                log::debug!("race cleanup after app drop: {err:#}");
            }
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn remove_detached_race_worktree(
        &mut self,
        race_id: String,
        project: String,
        path: String,
        main: String,
        kept: Vec<String>,
        journal: Vec<crate::db::SessionBeforeRemoval>,
        cx: &mut Context<Self>,
    ) {
        let before: Vec<SessionRow> = self
            .sessions
            .iter()
            .filter(|s| kept.contains(&s.id))
            .cloned()
            .collect();
        for session in self.sessions.iter_mut().filter(|s| kept.contains(&s.id)) {
            detach_session(session, &path, &main);
        }
        for session in &before {
            self.persist_session(&session.id);
        }
        let task = cx.background_executor().spawn({
            let (project, path) = (project.clone(), path.clone());
            async move { crate::git::worktrees::remove_worktree(&project, &path, true) }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    let done = path.clone();
                    this.db_write(
                        "race worktree journal cleanup (retries on restart)",
                        move |db| db.finish_worktree_removal(&done, &[]),
                    );
                    this.refresh_workspace(cx);
                    cx.notify();
                }
                Err(err) => {
                    log::warn!("race cleanup: remove {path}: {err:#}");
                    let kept_path = path.clone();
                    this.db_then(
                        cx,
                        move |db| db.finish_worktree_removal(&kept_path, &journal),
                        move |this, restored, cx| {
                            match restored {
                                Ok(()) => {
                                    for before in &before {
                                        if let Some(s) =
                                            this.sessions.iter_mut().find(|s| s.id == before.id)
                                        {
                                            restore_session(s, before);
                                        }
                                        this.persist_session(&before.id);
                                    }
                                }
                                Err(restore) => log::error!(
                                    "could not restore the threads of {path}: {restore:#}"
                                ),
                            }
                            this.race_cleanup_failed(
                                &race_id,
                                format!("{path} was kept: {err:#}"),
                                cx,
                            );
                        },
                    );
                }
            });
            if let Err(err) = landed {
                log::debug!("race cleanup after app drop: {err:#}");
            }
        })
        .detach();
    }
}
