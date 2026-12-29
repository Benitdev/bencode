//! Workspace tabs and split panes: selection, focus, split / close, docking,
//! resizing and the session rows panes are created from.
//!
//! Tab and layout state lives in `ui::layout::TabSet`, which keeps the
//! invariants; these methods persist rows, sync `selected_session_id` from
//! the active tab and notify GPUI.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::Context;

use super::tab_scope::{TabClosePlan, deck_tabs, is_blank_session, plan_tab_close};
use super::{BenCodeApp, NEW_SESSION_TITLE, now_ms};
use crate::db::SessionRow;
use crate::harness::{HarnessKind, catalog, session_purge};
use crate::ui::drag_drop::PaneDropTarget;
use crate::ui::layout::{
    FocusDir, LayoutNode, PaneEdge, SplitDir, WorkspaceTab, leaf, neighbor_leaf_id,
};

/// Suffix for session ids, so two sessions made in one millisecond differ.
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_session_id(now: i64) -> String {
    let seq = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    format!("bencode-{now}-{seq}")
}

/// Removes `harness`'s own files for `session` off the UI thread.
fn purge_cli_session(harness: String, session: String, cx: &mut Context<BenCodeApp>) {
    cx.background_executor()
        .spawn(async move {
            let homes = session_purge::homes(&harness);
            match session_purge::purge(&harness, &session, &homes) {
                Ok(removed) => {
                    log::info!("deleted {harness} session {session} ({removed} paths)")
                }
                Err(err) => log::error!("failed to delete {harness} session {session}: {err}"),
            }
        })
        .detach();
}

impl BenCodeApp {
    /// Makes `selected_session_id` (and the model picker) follow the active
    /// tab's focused pane.
    pub(crate) fn sync_selection(&mut self, cx: &mut Context<Self>) {
        // An open Bot's conversation is the one in view, over the tabs; or
        // the session it started, shown beside it, while that has focus.
        let bot = self.bot_focus_session().map(str::to_string);
        let in_bot = bot.is_some();
        let focused = bot.or_else(|| self.tabs.focused_session().map(str::to_string));
        if focused != self.selected_session_id {
            // MonoCode leaves edit mode when the thread changes.
            if self.editing_last_turn.is_some() {
                self.leave_edit_last_turn(cx);
            }
            if let Some(old_id) = self.selected_session_id.clone() {
                let current_prompt = self.prompt_input.read(cx).text().to_string();
                let tags = std::mem::take(&mut *self.mcp_tags.borrow_mut());
                if current_prompt.is_empty() && tags.is_empty() {
                    // Nothing to keep: no state is made for a thread just visited.
                    if let Some(thread) = self.threads.get_mut(&old_id) {
                        thread.draft = None;
                        thread.mcp_tags = None;
                    }
                } else {
                    let thread = self.thread_mut(&old_id);
                    thread.draft = (!current_prompt.is_empty()).then_some(current_prompt);
                    thread.mcp_tags = (!tags.is_empty()).then_some(tags);
                }
            }
            // MonoCode closes the composer's pickers when the thread changes.
            self.mcp_picker = None;
            self.folder_picker = None;
            self.skill_draft = None;
            self.token_picker = None;
            *self.mcp_tags.borrow_mut() = focused
                .as_ref()
                .and_then(|id| self.threads.get_mut(id)?.mcp_tags.take())
                .unwrap_or_default();
            let restored = focused
                .as_ref()
                .and_then(|id| self.thread(id)?.draft.as_ref())
                .cloned()
                .unwrap_or_default();
            self.prompt_input.update(cx, |input, cx| {
                input.set_text(restored, cx);
            });
            self.sync_prompt_placeholder(cx);
            // MonoCode's focus effect: a newly focused thread's prompt
            // takes the keyboard.
            if focused.is_some() {
                self.refocus_prompt(cx);
            }
        }
        let model = focused
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|s| s.id == id))
            .map(|s| s.model.as_str())
            .filter(|model| catalog::is_model_key(model))
            .map(str::to_string);
        if let Some(model) = model {
            self.selected_model = model;
        }
        self.selected_session_id = focused;
        if let Some(id) = &self.selected_session_id {
            self.unseen_agent_outcomes.remove(id);
        }
        self.sync_prompt_placeholder(cx);
        if let Some((kind, account_id)) = self.selected_session().and_then(|session| {
            if crate::remote::route(&session.cwd).is_some()
                || !crate::harness::accounts::supports_accounts(&session.harness)
            {
                return None;
            }
            let kind = HarnessKind::from_id(&session.harness)?;
            let account_id = self.session_account_id(session);
            (!self
                .catalog_probes
                .contains_key(&(kind, account_id.clone())))
            .then_some((kind, account_id))
        }) {
            self.refresh_model_catalog_for(kind, &account_id, cx);
        }
        if in_bot {
            // It belongs to no project, tab or dock: those stay as they were.
            cx.notify();
            return;
        }
        self.follow_focused_session_project(cx);
        self.follow_project_colors(cx);
        if self.is_terminal_open(cx) {
            // Each project has its own dock; a new one starts with a shell.
            self.ensure_project_terminal(cx);
        }
        self.remember_focused_tab();
        self.record_tab_visit();
        self.refresh_workspace_if_moved(cx);
        cx.notify();
    }

    fn record_tab_visit(&mut self) {
        let open: HashSet<&str> = self.tabs.tabs().iter().map(|t| t.id.as_str()).collect();
        let active = self.tabs.active_id();
        self.tab_history.prune(&open, active);
        if let Some(active) = active
            && !self.navigating_history
        {
            self.tab_history.record(active);
        }
    }

    /// MonoCode's Back (⌘[): the previously visited tab.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.close_settings(cx) {
            return;
        }
        // MonoCode `onRailBack`: Back leaves an open view first.
        if self.surface.is_some() {
            self.close_surface(cx);
            return;
        }
        if self.close_bot_view(cx) {
            return;
        }
        if let Some(id) = self.tab_history.back() {
            self.visit_from_history(&id, cx);
        }
    }

    /// MonoCode's Forward (⌘]).
    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        // MonoCode `onRailForward` closes every view.
        self.close_settings(cx);
        if self.surface.is_some() {
            self.close_surface(cx);
        }
        if let Some(id) = self.tab_history.forward() {
            self.visit_from_history(&id, cx);
        }
    }

    fn visit_from_history(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.navigating_history = true;
        self.switch_tab(tab_id, cx);
        self.navigating_history = false;
    }

    pub fn switch_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let left_bot = self.leave_bot_view(cx);
        if self.tabs.activate(tab_id) || left_bot {
            self.sync_selection(cx);
        }
    }

    /// Closes a tab and moves to the nearest tab of the same project (and
    /// workspace, while narrowed to one). The last such tab stays open, so
    /// closing never jumps to another project (MonoCode
    /// `planWorkspaceTabClose`).
    pub fn close_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let by_workspace = self.narrowed_workspace().is_some();
        match plan_tab_close(self.tabs.tabs(), &self.sessions, tab_id, by_workspace) {
            TabClosePlan::Close { next_active } => {
                if self.tabs.close_tab(tab_id) {
                    self.tabs.activate(&next_active);
                    self.prune_transcripts();
                    self.sync_selection(cx);
                }
            }
            TabClosePlan::Keep => self.keep_last_tab(tab_id, cx),
        }
    }

    /// The project's last tab stays on screen (MonoCode `onCloseTitleTab`):
    /// a split loses its focused pane (`onClosePane`); a single thread is
    /// swapped for a fresh one of the same kind, leaving the old one in the
    /// history (`onClearTabSession`). An empty tab is already as clear as it
    /// gets.
    fn keep_last_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.tabs().iter().find(|t| t.id == tab_id) else {
            return;
        };
        if tab.layout != leaf(&tab.focused) {
            let focused = tab.focused.clone();
            if self.tabs.close_pane(&focused) {
                self.prune_transcripts();
                self.sync_selection(cx);
            }
            return;
        }
        let Some(old) = self.sessions.iter().find(|s| s.id == tab.focused).cloned() else {
            return;
        };
        if is_blank_session(&old, self.is_agent_running_in(&old.id)) {
            return;
        }
        let fresh = self.create_session_row(&old.cwd, cx);
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == fresh) {
            // The blank replacement keeps the thread's harness, model and
            // worktree, so the tab stays where it was.
            session.harness = old.harness.clone();
            session.model = old.model.clone();
            session.runtime_mode = old.runtime_mode.clone();
            session.model_settings = old.model_settings.clone();
            session.worktree_cwd = old.worktree_cwd.clone();
            session.branch = old.branch.clone();
            repair_blank_session_harness(session);
        }
        self.persist_session(&fresh);
        if self.tabs.replace_pane(&old.id, &fresh) {
            self.prune_transcripts();
            self.sync_selection(cx);
        }
    }

    /// Drops cached transcript list state for sessions no longer in any open
    /// tab, running turn, or open Bot view (its chat or the thread its
    /// overview shows).
    pub(crate) fn prune_transcripts(&mut self) {
        let open_bot_session = self.bot_view_session().map(str::to_string);
        let overview_session = self.bot_shown_session().map(str::to_string);
        let tabs = &self.tabs;
        let runs = &self.runs;
        self.transcripts.retain(|id, _| {
            tabs.tab_of(id).is_some()
                || runs.contains_key(id)
                || open_bot_session.as_deref() == Some(id.as_str())
                || overview_session.as_deref() == Some(id.as_str())
        });
    }

    /// Tabs shown in the title bar: the current project's, in the focused
    /// workspace, plus the active one.
    pub fn deck_tabs(&self) -> Vec<&WorkspaceTab> {
        deck_tabs(
            self.tabs.tabs(),
            self.tabs.active_id(),
            &self.sessions,
            &self.current_cwd,
            self.narrowed_workspace(),
        )
    }

    /// The active tab's layout; `None` when no tab is open.
    pub fn active_layout(&self) -> Option<&LayoutNode> {
        self.tabs.active().map(|tab| &tab.layout)
    }

    /// Focuses an open pane, switching to its tab if needed.
    pub fn focus_pane(&mut self, pane_id: String, cx: &mut Context<Self>) {
        if self.focus_bot_pane(&pane_id, cx) {
            return;
        }
        if self.tabs.focus(&pane_id) {
            self.sync_selection(cx);
        }
    }

    /// Moves focus to the split pane next to the focused one.
    pub fn focus_adjacent_pane(&mut self, dir: FocusDir, cx: &mut Context<Self>) {
        let next = self
            .tabs
            .active()
            .and_then(|tab| neighbor_leaf_id(&tab.layout, &tab.focused, dir));
        if let Some(next) = next {
            self.focus_pane(next, cx);
        }
    }

    /// Splits pane `pane_id` of the active tab with a new session in the
    /// split pane's working directory.
    pub fn split_pane_from(&mut self, pane_id: &str, dir: SplitDir, cx: &mut Context<Self>) {
        if !self.tabs.active().is_some_and(|tab| tab.contains(pane_id)) {
            log::warn!("split ignored: pane {pane_id} is not in the active tab");
            return;
        }
        let cwd = self
            .sessions
            .iter()
            .find(|s| s.id == pane_id)
            .map(|s| s.cwd.clone())
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or_else(|| self.workspace(cx).cwd.clone());
        let new_id = self.create_session_row(&cwd, cx);
        self.tabs.split(pane_id, dir, &new_id);
        self.sync_selection(cx);
    }

    pub fn split_active_pane(&mut self, dir: SplitDir, cx: &mut Context<Self>) {
        let Some(current) = self.tabs.focused_session().map(str::to_string) else {
            return;
        };
        self.split_pane_from(&current, dir, cx);
    }

    /// Closes a pane; the last pane of a tab closes the tab.
    pub fn close_pane(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let last_pane_of = self
            .tabs
            .tab_of(pane_id)
            .filter(|tab| tab.layout == leaf(pane_id))
            .map(|tab| tab.id.clone());
        if let Some(tab_id) = last_pane_of {
            self.close_tab(&tab_id, cx);
            return;
        }
        if self.tabs.close_pane(pane_id) {
            self.prune_transcripts();
            self.sync_selection(cx);
        }
    }

    /// Stores the shares reported by a split's resize handle. No notify:
    /// the bencode-ui `SplitPane` already redraws while dragging.
    pub fn resize_split(&mut self, split_id: &str, shares: &[f32]) {
        self.tabs.resize(split_id, shares);
    }

    pub fn set_active_pane_drop(
        &mut self,
        over_id: String,
        edge: PaneEdge,
        cx: &mut Context<Self>,
    ) {
        let target = PaneDropTarget { over_id, edge };
        if self.active_pane_drop.as_ref() != Some(&target) {
            self.active_pane_drop = Some(target);
            cx.notify();
        }
    }

    /// Clears the pane drop hint if it points at `over_id` (the drag left it).
    pub fn clear_pane_drop(&mut self, over_id: &str, cx: &mut Context<Self>) {
        if self
            .active_pane_drop
            .as_ref()
            .is_some_and(|target| target.over_id == over_id)
        {
            self.active_pane_drop = None;
            cx.notify();
        }
    }

    pub fn set_active_file_drop(&mut self, target: Option<String>, cx: &mut Context<Self>) {
        if self.active_file_drop_target != target {
            self.active_file_drop_target = target;
            cx.notify();
        }
    }

    /// Drops both drag hints. Returns whether any was set.
    pub fn clear_drop_hints(&mut self) -> bool {
        let had_hint = self.active_pane_drop.is_some() || self.active_file_drop_target.is_some();
        self.active_pane_drop = None;
        self.active_file_drop_target = None;
        had_hint
    }

    /// Docks a dragged pane onto the hinted edge of another pane.
    pub fn handle_pane_drop(&mut self, from_id: &str, to_id: &str, cx: &mut Context<Self>) {
        let edge = self
            .active_pane_drop
            .take()
            .filter(|target| target.over_id == to_id)
            .map_or(PaneEdge::Right, |target| target.edge);
        self.clear_drop_hints();
        if self.tabs.dock(from_id, to_id, edge) {
            self.sync_selection(cx);
        } else {
            cx.notify();
        }
    }

    /// MonoCode `onPlaceTabOnPane`: tab `tab_id` joins the pane `to_id` on
    /// the hinted edge. Unlike MonoCode, an empty thread there is kept: the
    /// tab always lands beside it, never in its place.
    pub fn place_title_tab_on_pane(&mut self, tab_id: &str, to_id: &str, cx: &mut Context<Self>) {
        let edge = self
            .active_pane_drop
            .take()
            .filter(|target| target.over_id == to_id)
            .map_or(PaneEdge::Right, |target| target.edge);
        self.clear_drop_hints();
        if self.tabs.place_tab_on_pane(tab_id, to_id, edge) {
            self.sync_selection(cx);
        } else {
            cx.notify();
        }
    }

    /// Moves a split pane into a tab of its own.
    pub fn detach_pane_to_new_tab(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        self.clear_drop_hints();
        if self.tabs.detach(pane_id).is_some() {
            self.sync_selection(cx);
        } else {
            cx.notify();
        }
    }

    pub fn reorder_open_tabs(
        &mut self,
        from_index: usize,
        to_index: usize,
        cx: &mut Context<Self>,
    ) {
        // The indices come from the title bar, which shows only `deck_tabs`.
        let position = |ix: usize| {
            let id = self.deck_tabs().get(ix).map(|t| t.id.clone())?;
            self.tabs.tabs().iter().position(|t| t.id == id)
        };
        let (Some(from), Some(to)) = (position(from_index), position(to_index)) else {
            return;
        };
        if self.tabs.reorder(from, to) {
            cx.notify();
        }
    }

    /// Deletes a session row and every trace of it: panes in all tabs and
    /// its transcript state.
    pub fn delete_session(&mut self, id: &str, cx: &mut Context<Self>) {
        self.delete_thread(id, false, cx);
    }

    /// The delete dialogs' threads; with `cli`, also what each one's CLI
    /// keeps of its session.
    pub fn delete_threads(&mut self, ids: &[String], cli: bool, cx: &mut Context<Self>) {
        for id in ids {
            self.delete_thread(id, cli, cx);
        }
    }

    /// `delete_session`; with `cli`, the CLI's own copy of the session goes
    /// too once the row is gone (`session_purge`), so it cannot be resumed.
    fn delete_thread(&mut self, id: &str, cli: bool, cx: &mut Context<Self>) {
        if self.is_agent_running_in(id) {
            log::warn!("refusing to delete session {id} while its agent is running");
            return;
        }
        let purge = cli.then(|| self.cli_session(id)).flatten();
        self.vacate_pane(id, cx);
        // Out of the list first, so nothing saves the thread again; the
        // delete then runs behind its queued saves, which would otherwise
        // bring it back.
        let removed = self
            .sessions
            .iter()
            .position(|s| s.id == id)
            .map(|ix| self.sessions.remove(ix));
        self.transcripts.remove(id);
        self.sync_selection(cx);
        self.forget_thread_state(id);
        self.remove_room_run_state(id);
        let row = id.to_string();
        let id = id.to_string();
        self.db_then(
            cx,
            move |db| {
                db.delete_session(&row)?;
                crate::thread_files::remove(&row);
                // Only some threads are loaded: a thread left in the
                // database may resume the same CLI session.
                match purge {
                    Some((harness, session)) => {
                        match db.provider_session_shared(&row, &session) {
                            Ok(shared) => Ok((!shared).then_some((harness, session))),
                            Err(err) => {
                                // The row is gone either way; keep the files.
                                log::error!("failed to check CLI session {session}: {err:#}");
                                Ok(None)
                            }
                        }
                    }
                    None => Ok(None),
                }
            },
            move |this, deleted, cx| match deleted {
                Ok(purge) => {
                    this.checkpoints.forget(&id);
                    this.forget_folder_session(&id, cx);
                    if let Some((harness, session)) = purge {
                        purge_cli_session(harness, session, cx);
                    }
                }
                Err(err) => {
                    log::error!("failed to delete session {id}: {err:#}");
                    // Still in the database: back in the list it goes.
                    this.sessions.extend(removed);
                    cx.notify();
                }
            },
        );
    }

    /// The harness and CLI session id of thread `id`, when BenCode can
    /// delete that session: a local thread of a supported CLI whose session
    /// no other thread resumes.
    pub(crate) fn cli_session(&self, id: &str) -> Option<(String, String)> {
        let thread = self.sessions.iter().find(|s| s.id == id)?;
        let session = thread
            .provider_session_id
            .clone()
            .filter(|s| !s.is_empty())?;
        let shared = self
            .sessions
            .iter()
            .any(|s| s.id != id && s.provider_session_id.as_deref() == Some(session.as_str()));
        (session_purge::supported(&thread.harness)
            && crate::remote::route(&thread.cwd).is_none()
            && !shared)
            .then(|| (thread.harness.clone(), session))
    }

    /// Drops what the composer and the queue kept for a thread that no
    /// longer exists (MonoCode `sessionRemoval`). Runs after
    /// `sync_selection`, which saves the old selection's draft.
    fn forget_thread_state(&mut self, id: &str) {
        self.threads.remove(id);
        self.unseen_agent_outcomes.remove(id);
        self.new_worktrees.remove(id);
        self.transcripts.remove(id);
        if self
            .queue_editing
            .as_ref()
            .is_some_and(|(sid, _)| sid == id)
        {
            self.queue_editing = None;
        }
    }

    /// Takes `id` out of the tabs without leaving its project: a tab it fills
    /// alone moves focus like closing it would, and the project's last tab
    /// gets a fresh thread instead of closing.
    fn vacate_pane(&mut self, id: &str, cx: &gpui::App) {
        let alone_in = self
            .tabs
            .tab_of(id)
            .filter(|tab| tab.layout == leaf(id))
            .map(|tab| tab.id.clone());
        let Some(tab_id) = alone_in else {
            self.tabs.remove_session(id);
            return;
        };
        let by_workspace = self.narrowed_workspace().is_some();
        match plan_tab_close(self.tabs.tabs(), &self.sessions, &tab_id, by_workspace) {
            TabClosePlan::Close { next_active } => {
                self.tabs.close_tab(&tab_id);
                self.tabs.activate(&next_active);
            }
            TabClosePlan::Keep => {
                let cwd = self
                    .sessions
                    .iter()
                    .find(|s| s.id == id)
                    .map_or_else(|| self.current_cwd.clone(), |s| s.cwd.clone());
                let fresh = self.create_session_row(&cwd, cx);
                self.tabs.replace_pane(id, &fresh);
            }
        }
    }

    /// Opens a thread from history (sidebar, search): focuses it where it is
    /// open, else shows it in place of an empty pane of the active tab, else
    /// in a new tab. MonoCode `onSelectHistorySession`. A thread picked
    /// while Inbox, Notes or Automations is in view replaces it, so the
    /// click shows what it opened.
    pub fn open_session(&mut self, id: String, cx: &mut Context<Self>) {
        if super::bot_item_chats::is_item_chat_id(&id) || self.bots.item_chats.owner(&id).is_some()
        {
            self.open_bot_item_chat(&id, cx);
            return;
        }
        if self.surface.is_some() {
            self.close_surface(cx);
        }
        // A Bot's conversation opens as the Bot, never as a tab.
        if let Some(bot) = self.bot_for_session(&id).map(|bot| bot.id.clone()) {
            self.open_bot(&bot, cx);
            return;
        }
        self.leave_bot_view(cx);
        let mut discarded = None;
        if !self.tabs.focus(&id) {
            match self
                .blank_pane_in_active_tab(cx)
                .filter(|blank| *blank != id)
            {
                Some(blank) if self.tabs.replace_pane(&blank, &id) => {
                    self.discard_blank_session(&blank);
                    discarded = Some(blank);
                }
                _ => {
                    self.tabs.open(&id);
                }
            }
        }
        self.focus_session_workspace(&id);
        self.sync_selection(cx);
        if let Some(blank) = discarded {
            self.forget_thread_state(&blank);
        }
    }

    /// The active tab's focused pane if it is an empty thread, else its
    /// first empty one.
    fn blank_pane_in_active_tab(&self, cx: &gpui::App) -> Option<String> {
        let tab = self.tabs.active()?;
        let is_blank = |id: &str| {
            self.sessions
                .iter()
                .find(|s| s.id == id)
                .is_some_and(|s| self.can_reuse_blank_session(s, cx))
        };
        if is_blank(&tab.focused) {
            return Some(tab.focused.clone());
        }
        tab.leaf_ids().into_iter().find(|id| is_blank(id))
    }

    /// Drops a replaced thread that never received a prompt; MonoCode does
    /// not keep those either.
    fn discard_blank_session(&mut self, id: &str) {
        self.sessions.retain(|s| s.id != id);
        self.transcripts.remove(id);
        // Behind the thread's queued saves, which would bring it back.
        let row = id.to_string();
        self.db_write("drop empty session", move |db| {
            db.delete_session(&row)?;
            crate::thread_files::remove(&row);
            Ok(())
        });
    }

    /// Creates and persists a new session row with the welcome block.
    pub fn create_session_row(&mut self, cwd: &str, cx: &gpui::App) -> String {
        let now = now_ms();
        let id = next_session_id(now);
        // Derive the harness from the `harness:model` key directly so a new
        // thread opened before live model catalogs finish probing (or on a
        // model outside the built-in seeds) never falls back to Claude.
        let harness = catalog::harness_of(&self.selected_model).unwrap_or(HarnessKind::Claude);
        // MonoCode keeps `cwd` on the project and records the worktree apart.
        let worktree_cwd = self
            .worktree_focus()
            .filter(|_| crate::app::same_project_path(cwd, &self.current_cwd))
            .map(|focus| focus.path.clone());
        // The status shown may still be the previous project's; a snapshot
        // of this checkout fills the branch in when it lands.
        let branch = Some(self.git_status.branch.clone())
            .filter(|b| !b.is_empty())
            .filter(|_| {
                crate::app::same_project_path(
                    worktree_cwd.as_deref().unwrap_or(cwd),
                    &self.workspace(cx).cwd,
                )
            });

        let session = SessionRow {
            id: id.clone(),
            title: NEW_SESSION_TITLE.to_string(),
            cwd: cwd.to_string(),
            harness: harness.id().to_string(),
            model: self.selected_model.clone(),
            created_at: now,
            updated_at: now,
            branch,
            // No ring until the harness reports usage (MonoCode).
            context_used: None,
            context_window: None,
            blocks: Vec::new(),
            runtime_mode: Some(self.permission_mode.id().to_string()),
            worktree_cwd,
            model_settings: Some(self.preferred_model_settings(&self.selected_model, None)),
            ..Default::default()
        };

        self.sessions.insert(0, session);
        self.persist_session(&id);
        id
    }

    /// Creates a session in the current project (and focused worktree) and
    /// opens it in a new tab.
    pub fn create_new_session(&mut self, cx: &mut Context<Self>) {
        self.create_new_session_id(cx);
    }

    /// `/clear`: swaps the idle thread `id` for a fresh one in the same
    /// pane, project, worktree, model and account, so the next message starts
    /// a new provider session. The old thread stays in history; one with no
    /// message yet is kept as it is.
    pub fn clear_session(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.is_agent_running_in(id) || self.bot_for_session(id).is_some() {
            return;
        }
        let Some(old) = self.sessions.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        if is_blank_session(&old, false) {
            return;
        }
        let fresh = self.create_session_row(&old.cwd, cx);
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == fresh) {
            session.harness = old.harness;
            session.model = old.model;
            session.model_settings = old.model_settings;
            session.runtime_mode = old.runtime_mode;
            session.provider_account_id = old.provider_account_id;
            session.worktree_cwd = old.worktree_cwd;
            session.branch = old.branch;
            repair_blank_session_harness(session);
        }
        self.persist_session(&fresh);
        if !self.tabs.replace_pane(id, &fresh) {
            self.tabs.open(&fresh);
        }
        self.sync_selection(cx);
    }

    /// `create_new_session`, returning the new thread's id.
    pub fn create_new_session_id(&mut self, cx: &mut Context<Self>) -> String {
        self.leave_bot_view(cx);
        let cwd = self.current_cwd.clone();
        let id = self.create_session_row(&cwd, cx);
        self.tabs.open(&id);
        self.sync_selection(cx);
        id
    }
}

/// Aligns a blank thread's `harness` with its `harness:model` key if they
/// disagree (for example, a thread created before live catalogs loaded).
/// Threads that already have messages or a provider session id are untouched.
pub(crate) fn repair_blank_session_harness(session: &mut SessionRow) -> bool {
    if !session.blocks.is_empty() || session.provider_session_id.is_some() {
        return false;
    }
    let Some(harness) = catalog::harness_of(&session.model) else {
        return false;
    };
    if session.harness == harness.id() {
        return false;
    }
    session.harness = harness.id().to_string();
    session.provider_account_id = None;
    true
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::db::Block;

    #[test]
    fn repair_blank_session_harness_aligns_mismatched_blank_rows() {
        let mut session = SessionRow {
            id: "s1".into(),
            harness: "claude".into(),
            model: "antigravity:gemini-4-neon-high".into(),
            provider_account_id: Some("acct".into()),
            ..Default::default()
        };
        assert!(repair_blank_session_harness(&mut session));
        assert_eq!(session.harness, "antigravity");
        assert_eq!(session.provider_account_id, None);
        assert!(!repair_blank_session_harness(&mut session));
    }

    #[test]
    fn repair_blank_session_harness_leaves_started_or_legacy_rows_alone() {
        let mut started = SessionRow {
            id: "s2".into(),
            harness: "claude".into(),
            model: "antigravity:gemini-4-neon-high".into(),
            blocks: vec![Arc::new(Block::new("u1", "user", "hi"))],
            ..Default::default()
        };
        assert!(!repair_blank_session_harness(&mut started));
        assert_eq!(started.harness, "claude");

        let mut resumed = SessionRow {
            id: "s3".into(),
            harness: "claude".into(),
            model: "antigravity:gemini-4-neon-high".into(),
            provider_session_id: Some("prov-1".into()),
            ..Default::default()
        };
        assert!(!repair_blank_session_harness(&mut resumed));
        assert_eq!(resumed.harness, "claude");

        let mut legacy = SessionRow {
            id: "s4".into(),
            harness: "cursor".into(),
            model: "cursor:auto".into(),
            ..Default::default()
        };
        assert!(!repair_blank_session_harness(&mut legacy));
        assert_eq!(legacy.harness, "cursor");
    }
}
