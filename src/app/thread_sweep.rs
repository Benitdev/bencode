//! Settings › General › "Archive old threads" (BenCode's own; MonoCode
//! archives by hand only): keeps the list to what is current by archiving
//! threads with no new message for the chosen number of days. Off by
//! default; an archived thread keeps everything and comes back with
//! Unarchive, so nothing a thread is linked to (a worktree, an automation,
//! a board task, a Bot's launch card) loses it.
//!
//! The database picks the candidates (`db/thread_sweep.rs`); the app first
//! names what only it knows is still in use, so those never fill a batch:
//! a running or waiting turn, an open tab or the selected thread, queued
//! prompts, a Bot's own conversation, a Bot Room not finished. They are
//! checked again when the batch lands, since a turn may have started.

use std::time::Duration;

use gpui::Context;

use crate::app::{BenCodeApp, now_ms};
use crate::bots::rooms::RoomRunStatus;

/// The "Archive threads after" choices, in days.
pub const AGE_CHOICES: [u32; 3] = [7, 30, 90];
const DAY_MS: i64 = 86_400_000;
/// The first sweep waits out the launch, so it never competes with it.
const FIRST_SWEEP_AFTER: Duration = Duration::from_secs(60);
const SWEEP_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Threads archived per sweep; a long history drains over several.
const SWEEP_BATCH: usize = 500;

impl BenCodeApp {
    /// Sweeps a minute after launch, then every few hours.
    pub fn start_thread_sweep(&mut self, cx: &mut Context<Self>) {
        // A bench or snapshot run works on a copy and must leave it as is.
        if super::frame_bench::enabled() || super::snapshots_enabled() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_SWEEP_AFTER).await;
            loop {
                if this
                    .update(cx, |app, cx| app.sweep_old_threads(cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(SWEEP_EVERY).await;
            }
        })
        .detach();
    }

    /// Archives the threads idle for `archive_threads_after_days`, if set.
    pub(crate) fn sweep_old_threads(&mut self, cx: &mut Context<Self>) {
        let Some(days) = self.settings.archive_threads_after_days.filter(|d| *d > 0) else {
            return;
        };
        // Not while `db` is the in-memory fallback: it knows no thread.
        if self.db_writer.is_none() {
            return;
        }
        let cutoff = now_ms() - i64::from(days) * DAY_MS;
        let keep = self.threads_in_use();
        self.db_then(
            cx,
            move |db| db.stale_session_ids(cutoff, &keep, SWEEP_BATCH),
            move |this, ids, cx| {
                let ids = match ids {
                    Ok(ids) => ids,
                    Err(err) => {
                        log::error!("could not list idle threads: {err:#}");
                        return;
                    }
                };
                // Switched off or changed while the query ran.
                if this.settings.archive_threads_after_days != Some(days) {
                    return;
                }
                let in_use = this.threads_in_use();
                let idle: Vec<String> = ids
                    .into_iter()
                    .filter(|id| !in_use.contains(id))
                    .filter(|id| {
                        // A loaded thread may have moved on since its last save.
                        !this.sessions.iter().any(|s| {
                            s.id == *id && (s.updated_at >= cutoff || s.pinned || s.archived)
                        })
                    })
                    .collect();
                if idle.is_empty() {
                    return;
                }
                log::info!("archiving {} threads idle for {days} days", idle.len());
                // Memory first: a queued save of a loaded thread then carries it.
                for session in &mut this.sessions {
                    if idle.contains(&session.id) {
                        session.archived = true;
                    }
                }
                this.db_write("archive idle threads", move |db| db.archive_sessions(&idle));
                cx.notify();
            },
        );
    }

    /// The threads the app itself still uses, which no sweep archives.
    fn threads_in_use(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.runs.keys().cloned().collect();
        ids.extend(self.selected_session_id.clone());
        ids.extend(self.tabs.tabs().iter().flat_map(|tab| tab.leaf_ids()));
        ids.extend(
            self.settings
                .bots
                .iter()
                .filter_map(|b| b.session_id.clone()),
        );
        ids.extend(
            self.threads
                .iter()
                .filter(|(_, t)| !t.queue.is_empty())
                .map(|(id, _)| id.clone()),
        );
        ids.extend(
            self.rooms
                .runs
                .iter()
                .filter(|(_, run)| {
                    matches!(
                        run.status,
                        RoomRunStatus::Running
                            | RoomRunStatus::WaitingGate { .. }
                            | RoomRunStatus::BudgetReached
                    )
                })
                .map(|(id, _)| id.clone()),
        );
        ids.sort();
        ids.dedup();
        ids
    }
}
