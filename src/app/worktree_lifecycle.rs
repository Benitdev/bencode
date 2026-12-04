//! Settings › Worktrees, ported from MonoCode `WorktreesPage.tsx`,
//! `useProjectWorktrees.ts`, `CreateWorktreeDialog.tsx`, `worktrees.ts`,
//! `onRemoveWorktree` (`App.tsx`) and `worktrees.rs::remove_with_sessions`.
//!
//! The page lists one project's linked worktrees, chosen from the open,
//! recent and archived projects, and creates new ones. Deleting asks once
//! and is then always forced. Threads that used the worktree are deleted
//! (the dialog's switch) or detached through the database's removal
//! journal *before* git deletes the folder: a failed deletion restores
//! them, and a crash is settled on the next launch
//! (`db/worktree_removals.rs`). Detached threads wait for a new working
//! copy (`ui/composer/removed_worktree.rs`).

use std::collections::HashMap;

use anyhow::Result;
use gpui::Context;

use crate::app::file_pane::PaneTab;
use crate::app::{BenCodeApp, is_path_in_project, normalize_project_path, same_project_path};
use crate::db::{AppDb, SessionBeforeRemoval, SessionRow};
use crate::git::Worktree;
use crate::git::worktrees::{
    create_worktree, head_commit_time, list_worktrees, remove_clean_worktree, remove_worktree,
};
use crate::git::{Branch, list_branches};

/// The page's project and what was last loaded for it. A failed reload
/// keeps the last list (MonoCode `useProjectWorktrees`).
#[derive(Default)]
pub struct WorktreesPage {
    pub project: String,
    /// `None` until the first load lands.
    pub trees: Option<Vec<Worktree>>,
    /// Threads stored in each worktree, by worktree path.
    pub stored_sessions: HashMap<String, Vec<String>>,
    /// When each worktree was last worked in (ms): its latest stored
    /// thread, else its folder's modification time. Read by the cleanup.
    pub stored_activity: HashMap<String, i64>,
    pub branches: Vec<Branch>,
    pub load_error: Option<String>,
    pub loading: bool,
    /// The last failed deletion, shown above the list.
    pub error: Option<String>,
    /// A failed deletion invalidated the list; Delete waits for a reload.
    pub refreshing_after_failure: bool,
    generation: u64,
}

impl WorktreesPage {
    pub fn main(&self) -> Option<&Worktree> {
        self.trees.as_ref()?.iter().find(|t| t.is_main)
    }

    pub fn linked(&self) -> impl Iterator<Item = &Worktree> {
        self.trees.iter().flatten().filter(|t| !t.is_main)
    }

    pub(crate) fn stored(&self, path: &str) -> &[String] {
        self.stored_sessions.get(path).map_or(&[], Vec::as_slice)
    }
}

/// The open "Create worktree" dialog. The new branch's name lives in
/// `BenCodeApp::worktree_branch_input`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorktreeCreation {
    /// "Use an existing local branch" rather than "Create a new branch".
    pub existing: bool,
    pub existing_branch: String,
    /// "Start from": `HEAD` or a branch.
    pub base: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// The open "Delete worktree?" dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct WorktreeDeletion {
    pub tree: Worktree,
    /// Threads using the worktree when the dialog opened.
    pub session_ids: Vec<String>,
    /// "Also delete associated sessions".
    pub delete_sessions: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// MonoCode `WorktreesPage`: why the delete button is disabled.
pub fn deletion_blocker(tree: &Worktree) -> Option<&'static str> {
    if tree.locked {
        Some("Unlock this worktree in Git first")
    } else if tree.branch.is_none() {
        Some("Create a branch before deleting this detached worktree")
    } else {
        None
    }
}

/// MonoCode `WorktreesPage` `projects`: the open project, then recent
/// ones, then archived ones, each once.
pub fn project_choices(current: &str, recents: &[String], archived: &[String]) -> Vec<String> {
    let mut choices: Vec<String> = Vec::new();
    for path in std::iter::once(current)
        .chain(recents.iter().map(String::as_str))
        .chain(archived.iter().map(String::as_str))
    {
        let path = normalize_project_path(path);
        if path.is_empty() || path == "~" || choices.iter().any(|c| same_project_path(c, &path)) {
            continue;
        }
        choices.push(path);
    }
    choices
}

/// The thread's working directory: its worktree, else its folder.
fn work_dir(session: &SessionRow) -> &str {
    session
        .worktree_cwd
        .as_deref()
        .filter(|w| !w.is_empty())
        .unwrap_or(&session.cwd)
}

/// MonoCode `worktreeSessionIds`: the stored ids, with live threads taking
/// precedence over what was last saved for them.
pub fn worktree_session_ids(path: &str, stored: &[String], sessions: &[SessionRow]) -> Vec<String> {
    let mut ids: Vec<String> = stored
        .iter()
        .filter(|id| !sessions.iter().any(|s| &s.id == *id))
        .cloned()
        .collect();
    ids.extend(
        sessions
            .iter()
            .filter(|s| !s.worktree_removed && is_path_in_project(work_dir(s), path))
            .map(|s| s.id.clone()),
    );
    ids
}

/// MonoCode `detachSessionWorktree`, in memory; the database side is
/// `AppDb::prepare_worktree_removal`.
pub fn detach_session(session: &mut SessionRow, path: &str, project_cwd: &str) {
    if session.worktree_cwd.as_deref().is_none_or(str::is_empty) {
        session.worktree_cwd = Some(session.cwd.clone());
    }
    if is_path_in_project(&session.cwd, path) {
        session.cwd = project_cwd.to_string();
    }
    session.worktree_removed = true;
    session.branch = None;
    session.provider_session_id = None;
    session.context_used = None;
    session.context_window = None;
}

/// Puts back what `detach_session` changed.
pub(crate) fn restore_session(session: &mut SessionRow, before: &SessionRow) {
    session.cwd = before.cwd.clone();
    session.worktree_cwd = before.worktree_cwd.clone();
    session.worktree_removed = before.worktree_removed;
    session.branch = before.branch.clone();
    session.provider_session_id = before.provider_session_id.clone();
    session.context_used = before.context_used;
    session.context_window = before.context_window;
}

struct Stored {
    sessions: HashMap<String, Vec<String>>,
    activity: HashMap<String, i64>,
}

type PageLoad = (Result<(Vec<Worktree>, Stored)>, Vec<Branch>);

/// A local folder's modification time (ms); `None` on a machine.
fn folder_modified(path: &str) -> Option<i64> {
    if crate::remote::is_remote(path) {
        return None;
    }
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// The page's data, off the UI thread: the working copies, the threads
/// stored in each and when they last worked there (through a read-only
/// connection) and the branches.
fn load_page(project: &str, db_file: Option<std::path::PathBuf>) -> PageLoad {
    let trees = list_worktrees(project).and_then(|trees| {
        let mut stored = Stored {
            sessions: HashMap::new(),
            activity: HashMap::new(),
        };
        let active_sessions = db_file
            .map(|file| AppDb::open_reader(&file)?.list_active_session_dirs())
            .transpose()?
            .unwrap_or_default();
        for tree in trees.iter().filter(|t| !t.is_main) {
            let mut ids = Vec::new();
            let mut last = None;
            for (id, cwd, updated_at) in &active_sessions {
                let expanded = if cwd == "~" {
                    std::env::var_os("HOME")
                        .map(|h| std::path::PathBuf::from(h).to_string_lossy().into_owned())
                        .unwrap_or_else(|| cwd.clone())
                } else if let Some(rest) = cwd.strip_prefix("~/") {
                    std::env::var_os("HOME")
                        .map(|h| {
                            std::path::PathBuf::from(h)
                                .join(rest)
                                .to_string_lossy()
                                .into_owned()
                        })
                        .unwrap_or_else(|| cwd.clone())
                } else {
                    cwd.clone()
                };
                if is_path_in_project(&expanded, &tree.path) {
                    ids.push(id.clone());
                    last = Some(last.map_or(*updated_at, |prev: i64| prev.max(*updated_at)));
                }
            }
            if !ids.is_empty() || !active_sessions.is_empty() {
                stored.sessions.insert(tree.path.clone(), ids);
            }
            // Work no thread recorded counts too: a commit, a new file.
            let last = [
                last,
                folder_modified(&tree.path),
                head_commit_time(&tree.path),
            ]
            .into_iter()
            .flatten()
            .max();
            if let Some(at) = last {
                stored.activity.insert(tree.path.clone(), at);
            }
        }
        Ok((trees, stored))
    });
    (trees, list_branches(project))
}

impl BenCodeApp {
    /// The page's project picker: open, recent and archived projects.
    pub fn worktree_project_choices(&self) -> Vec<String> {
        let archived: Vec<String> = self
            .settings
            .rail
            .archived_projects
            .iter()
            .map(|p| p.path.clone())
            .collect();
        project_choices(&self.current_cwd, &self.recent_projects, &archived)
    }

    /// Settings › Worktrees opened: starts on the open project.
    pub fn open_worktrees_page(&mut self, cx: &mut Context<Self>) {
        let project = self
            .worktree_project_choices()
            .into_iter()
            .next()
            .unwrap_or_default();
        self.select_worktrees_project(&project, cx);
    }

    /// MonoCode `onSelectProject`.
    /// A cleanup removing worktrees keeps the page on its project.
    pub fn select_worktrees_project(&mut self, project: &str, cx: &mut Context<Self>) {
        if self.worktree_cleanup_running() {
            return;
        }
        let page = &mut self.worktrees_page;
        if !same_project_path(&page.project, project) {
            page.trees = None;
            page.stored_sessions.clear();
            page.stored_activity.clear();
            page.branches.clear();
            page.load_error = None;
        }
        page.project = project.to_string();
        page.error = None;
        self.worktree_deletion = None;
        self.worktree_cleanup = None;
        self.load_worktrees_page(cx);
    }

    /// Reconciles any interrupted `worktree_removals` journal entries for a
    /// remote machine once its connection is live, checking `<path>/.git` on
    /// the host instead of locally.
    pub(crate) fn reconcile_remote_worktrees(&mut self, machine_id: &str, cx: &mut Context<Self>) {
        let Some(db_file) = self.db.file_path() else {
            return;
        };
        let machine = machine_id.to_string();
        let task = cx.background_executor().spawn(async move {
            let pending = match AppDb::open_reader(&db_file)
                .and_then(|db| db.pending_remote_worktree_removals(&machine))
            {
                Ok(rows) => rows,
                Err(err) => {
                    log::warn!("could not read remote worktree journal for {machine}: {err:#}");
                    return Vec::new();
                }
            };
            let mut settled = Vec::new();
            for (rowid, path, json) in pending {
                let Some(Ok(route)) = crate::remote::route(&path) else {
                    continue;
                };
                let git_path = format!("{}/.git", route.host_path.trim_end_matches('/'));
                match route.call::<Option<bencode_core::remote::protocol::MetaWire>>(
                    bencode_core::remote::protocol::Request::Stat { path: git_path },
                ) {
                    Ok(meta) => settled.push((rowid, path, json, meta.is_some())),
                    Err(err) => {
                        log::debug!("deferring remote worktree reconcile for {path}: {err}");
                    }
                }
            }
            settled
        });
        cx.spawn(async move |this, cx| {
            let settled = task.await;
            if settled.is_empty() {
                return;
            }
            let updated = this.update(cx, |this, cx| {
                // Never settle a worktree whose deletion is actively running in this window.
                let settled: Vec<_> = settled
                    .into_iter()
                    .filter(|(_, path, _, _)| {
                        !this.deleting_worktree(path) && !this.worktree_cleanup_running()
                    })
                    .collect();
                if settled.is_empty() {
                    return;
                }
                this.db_then(
                    cx,
                    move |db| -> anyhow::Result<Vec<crate::db::SessionRow>> {
                        let mut restored_ids = Vec::new();
                        for (rowid, path, json, survived) in settled {
                            match db.settle_remote_worktree_removal(rowid, &path, &json, survived) {
                                Ok(ids) => restored_ids.extend(ids),
                                Err(err) => {
                                    log::error!(
                                        "could not settle remote worktree deletion of {path}: {err:#}"
                                    );
                                }
                            }
                        }
                        if restored_ids.is_empty() {
                            return Ok(Vec::new());
                        }
                        db.get_sessions_by_ids(&restored_ids)
                    },
                    |this, rows, cx| {
                        let rows = match rows {
                            Ok(rows) => rows,
                            Err(err) => {
                                log::error!(
                                    "could not reload sessions after remote worktree reconcile: {err:#}"
                                );
                                return;
                            }
                        };
                        let mut changed = false;
                        for restored in rows {
                            if let Some(existing) =
                                this.sessions.iter_mut().find(|s| s.id == restored.id)
                            {
                                existing.cwd = restored.cwd;
                                existing.worktree_cwd = restored.worktree_cwd;
                                existing.worktree_removed = restored.worktree_removed;
                                existing.branch = restored.branch;
                                existing.provider_session_id = restored.provider_session_id;
                                existing.context_used = restored.context_used;
                                existing.context_window = restored.context_window;
                                changed = true;
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    },
                );
            });
            if let Err(err) = updated {
                log::debug!("remote worktree reconcile after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// MonoCode `refresh`: reloads the page's project; a superseded load
    /// is dropped.
    pub fn load_worktrees_page(&mut self, cx: &mut Context<Self>) {
        let page = &mut self.worktrees_page;
        page.generation += 1;
        let generation = page.generation;
        page.loading = !page.project.is_empty();
        let project = page.project.clone();
        cx.notify();
        if project.is_empty() {
            return;
        }
        if let Some(parsed) = bencode_core::remote::path::parse(&project) {
            self.reconcile_remote_worktrees(parsed.machine, cx);
        }
        let db_file = self.db.file_path();
        let task = cx
            .background_executor()
            .spawn(async move { load_page(&project, db_file) });
        cx.spawn(async move |this, cx| {
            let (trees, branches) = task.await;
            let landed = this.update(cx, |this, cx| {
                let page = &mut this.worktrees_page;
                if page.generation != generation {
                    return;
                }
                page.loading = false;
                page.refreshing_after_failure = false;
                match trees {
                    Ok((trees, stored)) => {
                        page.trees = Some(trees);
                        page.stored_sessions = stored.sessions;
                        page.stored_activity = stored.activity;
                        page.branches = branches;
                        page.load_error = None;
                    }
                    Err(err) => {
                        log::warn!("worktrees of {}: {err:#}", page.project);
                        page.load_error = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("worktrees page load after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Threads in the worktree at `path`, as the page counts them.
    pub fn worktree_session_count(&self, path: &str) -> usize {
        worktree_session_ids(path, self.worktrees_page.stored(path), &self.sessions).len()
    }

    // ---- Create ----

    pub fn open_worktree_creation(&mut self, cx: &mut Context<Self>) {
        if self.worktrees_page.main().is_none() {
            return;
        }
        self.worktree_branch_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.worktree_creation = Some(WorktreeCreation {
            base: "HEAD".into(),
            ..Default::default()
        });
        cx.notify();
    }

    pub fn close_worktree_creation(&mut self, cx: &mut Context<Self>) {
        if self.worktree_creation.as_ref().is_some_and(|c| c.busy) {
            return;
        }
        self.worktree_creation = None;
        cx.notify();
    }

    /// "Create a new branch" / "Use an existing local branch"; either
    /// clears the name.
    pub fn set_worktree_creation_existing(&mut self, existing: bool, cx: &mut Context<Self>) {
        let Some(creation) = self.worktree_creation.as_mut() else {
            return;
        };
        creation.existing = existing;
        creation.existing_branch.clear();
        self.worktree_branch_input
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    pub fn set_worktree_creation_branch(&mut self, branch: &str, cx: &mut Context<Self>) {
        if let Some(creation) = self.worktree_creation.as_mut() {
            creation.existing_branch = branch.to_string();
            cx.notify();
        }
    }

    pub fn set_worktree_creation_base(&mut self, base: &str, cx: &mut Context<Self>) {
        if let Some(creation) = self.worktree_creation.as_mut() {
            creation.base = base.to_string();
            cx.notify();
        }
    }

    /// The branch the dialog would create or check out.
    pub fn worktree_creation_name(&self, cx: &gpui::App) -> String {
        match &self.worktree_creation {
            Some(c) if c.existing => c.existing_branch.trim().to_string(),
            Some(_) => self
                .worktree_branch_input
                .read(cx)
                .text()
                .trim()
                .to_string(),
            None => String::new(),
        }
    }

    /// The dialog's Create worktree: `git worktree add` from the project.
    pub fn confirm_worktree_creation(&mut self, cx: &mut Context<Self>) {
        let name = self.worktree_creation_name(cx);
        let project = self.worktrees_page.project.clone();
        let Some(creation) = self.worktree_creation.as_mut().filter(|c| !c.busy) else {
            return;
        };
        if name.is_empty() {
            return;
        }
        creation.busy = true;
        creation.error = None;
        let (base, existing) = (creation.base.clone(), creation.existing);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { create_worktree(&project, &name, &base, existing) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.worktree_creation = None;
                        this.load_worktrees_page(cx);
                        this.refresh_workspace(cx);
                    }
                    Err(err) => {
                        log::warn!("create worktree: {err:#}");
                        if let Some(creation) = this.worktree_creation.as_mut() {
                            creation.busy = false;
                            creation.error = Some(format!("{err:#}"));
                        }
                    }
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("worktree creation after app drop: {err:#}");
            }
        })
        .detach();
    }

    // ---- Delete ----

    /// The page's trash button.
    pub fn open_worktree_deletion(&mut self, path: &str, cx: &mut Context<Self>) {
        let page = &self.worktrees_page;
        if page.refreshing_after_failure || page.load_error.is_some() {
            return;
        }
        let Some(tree) = page
            .linked()
            .find(|t| same_project_path(&t.path, path))
            .cloned()
        else {
            return;
        };
        if deletion_blocker(&tree).is_some() {
            return;
        }
        let session_ids = worktree_session_ids(&tree.path, page.stored(&tree.path), &self.sessions);
        self.worktrees_page.error = None;
        self.worktree_deletion = Some(WorktreeDeletion {
            session_ids,
            tree,
            delete_sessions: false,
            busy: false,
            error: None,
        });
        cx.notify();
    }

    pub fn close_worktree_deletion(&mut self, cx: &mut Context<Self>) {
        if self.worktree_deletion.as_ref().is_some_and(|d| d.busy) {
            return;
        }
        self.worktree_deletion = None;
        cx.notify();
    }

    pub fn set_delete_worktree_sessions(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(deletion) = self.worktree_deletion.as_mut() {
            deletion.delete_sessions = on;
            cx.notify();
        }
    }

    /// MonoCode `assertWorktreeFilesClosed`: a file tab or a terminal still
    /// open inside the worktree.
    pub(crate) fn worktree_in_use(&self, path: &str, cx: &gpui::App) -> bool {
        let workspace = self.workspace_path();
        let files = self
            .file_pane
            .entries()
            .iter()
            .any(|entry| match &entry.tab {
                PaneTab::File { path: file } => {
                    let file = if file.starts_with('/') {
                        file.clone()
                    } else {
                        format!("{}/{file}", workspace.trim_end_matches('/'))
                    };
                    is_path_in_project(&file, path)
                }
                PaneTab::Image { path: file } => is_path_in_project(file, path),
                PaneTab::Review { cwd, .. }
                | PaneTab::Changes { cwd, .. }
                | PaneTab::SessionChanges { cwd, .. }
                | PaneTab::Commit { cwd, .. }
                | PaneTab::FileHistory { cwd, .. } => is_path_in_project(cwd, path),
                // A terminal is in its dock's tabs, which `any_in` reads.
                PaneTab::Browser { .. }
                | PaneTab::WorkItem { .. }
                | PaneTab::Terminal { .. }
                | PaneTab::Race { .. } => false,
            });
        files || self.terminals(cx).any_in(path)
    }

    fn fail_worktree_deletion(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(deletion) = self.worktree_deletion.as_mut() {
            deletion.busy = false;
            deletion.error = Some(message);
        }
        cx.notify();
    }

    /// A deletion that did not finish: the dialog closes, the error shows
    /// on the page, and Delete waits for a fresh list (MonoCode
    /// `setRefreshingAfterFailure`).
    fn abandon_worktree_deletion(&mut self, message: String, cx: &mut Context<Self>) {
        self.worktree_deletion = None;
        self.worktrees_page.error = Some(message);
        self.worktrees_page.refreshing_after_failure = true;
        self.load_worktrees_page(cx);
        self.refresh_workspace(cx);
    }

    /// The dialog's Delete: the sessions (if asked), the journal entry
    /// that detaches the kept threads, then `git worktree remove --force`.
    pub fn confirm_worktree_deletion(&mut self, cx: &mut Context<Self>) {
        let Some(deletion) = self.worktree_deletion.clone().filter(|d| !d.busy) else {
            return;
        };
        let path = deletion.tree.path.clone();
        let project = self.worktrees_page.project.clone();
        let Some(main) = self.worktrees_page.main().map(|t| t.path.clone()) else {
            return;
        };
        if self.worktree_in_use(&path, cx) {
            return self.fail_worktree_deletion(
                "Close the files and terminals open in this worktree first.".into(),
                cx,
            );
        }
        if let Some(d) = self.worktree_deletion.as_mut() {
            d.busy = true;
            d.error = None;
        }
        cx.notify();
        // On the writer: queued saves decide which threads the database
        // places here.
        let listed = path.clone();
        self.db_then(
            cx,
            move |db| db.session_ids_in_worktree(&listed),
            move |this, stored, cx| {
                this.detach_worktree_threads(
                    stored,
                    path,
                    main,
                    project,
                    deletion.delete_sessions,
                    cx,
                )
            },
        );
    }

    /// The dialog is still waiting on the deletion of `path`.
    fn deleting_worktree(&self, path: &str) -> bool {
        self.worktree_deletion
            .as_ref()
            .is_some_and(|d| d.busy && d.tree.path == path)
    }

    /// Deletion, second step: with the threads the database places in
    /// `path`, deletes them (if asked) and writes the journal entry that
    /// detaches the ones kept.
    fn detach_worktree_threads(
        &mut self,
        stored: Result<Vec<String>>,
        path: String,
        main: String,
        project: String,
        delete_sessions: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.deleting_worktree(&path) {
            return;
        }
        let stored = match stored {
            Ok(ids) => ids,
            Err(err) => return self.fail_worktree_deletion(format!("{err:#}"), cx),
        };
        let ids = worktree_session_ids(&path, &stored, &self.sessions);
        if ids.iter().any(|id| self.is_agent_running_in(id)) {
            return self.fail_worktree_deletion(
                "Close the terminals and agent processes using this worktree first.".into(),
                cx,
            );
        }
        let sessions_deleted = delete_sessions && !ids.is_empty();
        if sessions_deleted {
            // Each delete is queued ahead of the journal entry below.
            for id in &ids {
                self.delete_session(id, cx);
            }
        }
        let kept = if sessions_deleted { Vec::new() } else { ids };
        // Detach before git runs; the journal restores them on failure.
        // `None`: a thread that was to be deleted is still here.
        let job = {
            let (path, main, kept) = (path.clone(), main.clone(), kept.clone());
            move |db: &AppDb| {
                if sessions_deleted
                    && db
                        .session_ids_in_worktree(&path)
                        .map_or(true, |left| !left.is_empty())
                {
                    return Ok(None);
                }
                db.prepare_worktree_removal(&path, &main, &kept).map(Some)
            }
        };
        self.db_then(cx, job, move |this, journal, cx| {
            if !this.deleting_worktree(&path) {
                // Dialog was cancelled while prepare_worktree_removal ran; roll back
                // the journal and sync any restored sessions (including earlier merged
                // journal rows) back into memory.
                if let Ok(Some(journal)) = journal {
                    let rollback_path = path.clone();
                    this.db_then(
                        cx,
                        move |db| -> anyhow::Result<Vec<SessionRow>> {
                            let restored_ids =
                                db.finish_worktree_removal(&rollback_path, &journal)?;
                            if restored_ids.is_empty() {
                                return Ok(Vec::new());
                            }
                            db.get_sessions_by_ids(&restored_ids)
                        },
                        |this, rows, cx| match rows {
                            Ok(rows) => {
                                let mut changed = false;
                                for restored in &rows {
                                    if let Some(s) =
                                        this.sessions.iter_mut().find(|s| s.id == restored.id)
                                    {
                                        restore_session(s, restored);
                                        changed = true;
                                    }
                                }
                                if changed {
                                    cx.notify();
                                }
                            }
                            Err(err) => {
                                log::error!("rollback cancelled worktree removal failed: {err:#}");
                            }
                        },
                    );
                }
                return;
            }
            match journal {
                Ok(Some(journal)) => {
                    let deleted_path = path.clone();
                    let deleted_main = main.clone();
                    this.execute_detached_worktree_removal(
                        DetachedWorktreeRemoval {
                            path,
                            main,
                            project,
                            kept,
                            journal,
                            only_clean: false,
                            cleanup_label: "worktree journal cleanup (retries on restart)",
                            warn_prefix: "delete worktree",
                        },
                        move |this, outcome, cx| match outcome {
                            DetachedWorktreeOutcome::Removed => {
                                this.worktree_deletion = None;
                                this.worktree_deleted(&deleted_path, &deleted_main, cx);
                            }
                            DetachedWorktreeOutcome::Kept {
                                remove_error,
                                restore_error,
                            } => {
                                let mut message = remove_error;
                                if let Some(restore) = restore_error {
                                    message = format!(
                                        "{message}. Sessions remain detached until recovery on restart: {restore}"
                                    );
                                }
                                if sessions_deleted {
                                    message = format!(
                                        "The sessions were deleted, but the worktree was kept. {message}"
                                    );
                                }
                                this.abandon_worktree_deletion(message, cx);
                                this.sync_prompt_placeholder(cx);
                            }
                        },
                        cx,
                    );
                }
                Ok(None) => this.abandon_worktree_deletion(
                    "Some sessions could not be deleted, so the worktree was kept.".into(),
                    cx,
                ),
                Err(err) => this.fail_worktree_deletion(format!("{err:#}"), cx),
            }
        });
    }
}

pub(crate) struct DetachedWorktreeRemoval {
    pub path: String,
    pub main: String,
    pub project: String,
    pub kept: Vec<String>,
    pub journal: Vec<SessionBeforeRemoval>,
    /// Git's own removal without `--force`, which refuses changes (the
    /// cleanup's); otherwise forced, the user having confirmed this one.
    pub only_clean: bool,
    pub cleanup_label: &'static str,
    pub warn_prefix: &'static str,
}

pub(crate) enum DetachedWorktreeOutcome {
    Removed,
    Kept {
        remove_error: String,
        restore_error: Option<String>,
    },
}

impl BenCodeApp {
    /// Deletion, last step: the kept threads are detached in the database;
    /// detaches them here, runs `git worktree remove` (`--force` unless
    /// `only_clean`), and either
    /// clears the journal or rolls back the detached sessions on failure.
    pub(crate) fn execute_detached_worktree_removal(
        &mut self,
        req: DetachedWorktreeRemoval,
        on_done: impl FnOnce(&mut Self, DetachedWorktreeOutcome, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let DetachedWorktreeRemoval {
            path,
            main,
            project,
            kept,
            journal,
            only_clean,
            cleanup_label,
            warn_prefix,
        } = req;
        let before: Vec<SessionRow> = self
            .sessions
            .iter()
            .filter(|s| kept.contains(&s.id))
            .cloned()
            .collect();
        for session in self.sessions.iter_mut().filter(|s| kept.contains(&s.id)) {
            detach_session(session, &path, &main);
        }
        // A save queued while the journal was written still named the worktree.
        for session in &before {
            self.persist_session(&session.id);
        }
        cx.notify();
        let task = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                if only_clean {
                    remove_clean_worktree(&project, &path)
                } else {
                    remove_worktree(&project, &path, true)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    // The threads are already durably detached; a leftover
                    // journal entry is settled on the next launch.
                    let done = path.clone();
                    this.db_write(cleanup_label, move |db| {
                        db.finish_worktree_removal(&done, &[]).map(|_| ())
                    });
                    on_done(this, DetachedWorktreeOutcome::Removed, cx);
                }
                Err(err) => {
                    log::warn!("{warn_prefix} {path}: {err:#}");
                    let remove_error = format!("{err:#}");
                    let kept_path = path.clone();
                    this.db_then(
                        cx,
                        move |db| -> anyhow::Result<Vec<SessionRow>> {
                            let restored_ids = db.finish_worktree_removal(&kept_path, &journal)?;
                            if restored_ids.is_empty() {
                                return Ok(Vec::new());
                            }
                            db.get_sessions_by_ids(&restored_ids)
                        },
                        move |this, restored, cx| {
                            let restore_error = match restored {
                                Ok(rows) => {
                                    for restored in &rows {
                                        if let Some(s) =
                                            this.sessions.iter_mut().find(|s| s.id == restored.id)
                                        {
                                            restore_session(s, restored);
                                        }
                                        // As above: what the database holds is this again.
                                        this.persist_session(&restored.id);
                                    }
                                    None
                                }
                                Err(restore) => {
                                    log::error!(
                                        "could not restore the threads of {path}: {restore:#}"
                                    );
                                    Some(format!("{restore:#}"))
                                }
                            };
                            on_done(
                                this,
                                DetachedWorktreeOutcome::Kept {
                                    remove_error,
                                    restore_error,
                                },
                                cx,
                            );
                        },
                    );
                }
            });
            if let Err(err) = landed {
                log::debug!("{warn_prefix} after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Git removed the folder (MonoCode `onDeleted`): the page and the
    /// open project move to the main checkout if they were inside it.
    pub(crate) fn worktree_deleted(&mut self, path: &str, main: &str, cx: &mut Context<Self>) {
        if is_path_in_project(&self.worktrees_page.project, path) {
            self.worktrees_page.project = main.to_string();
        }
        if self
            .worktree_focus()
            .is_some_and(|f| is_path_in_project(&f.path, path))
        {
            self.select_workspace(None, cx);
        }
        if is_path_in_project(&self.current_cwd, path) {
            self.switch_project(main.to_string(), cx);
        }
        self.sync_prompt_placeholder(cx);
        self.load_worktrees_page(cx);
        self.refresh_workspace(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Worktree {
        Worktree {
            path: "/p-worktrees/mc-a".into(),
            branch: Some("mc/a".into()),
            head: "0123456789abcdef".into(),
            dirty: Some(false),
            ..Default::default()
        }
    }

    fn session(id: &str, cwd: &str, worktree: Option<&str>) -> SessionRow {
        SessionRow {
            id: id.into(),
            cwd: cwd.into(),
            worktree_cwd: worktree.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn locked_and_detached_worktrees_cannot_be_deleted() {
        assert_eq!(deletion_blocker(&tree()), None);
        assert_eq!(
            deletion_blocker(&Worktree {
                locked: true,
                ..tree()
            }),
            Some("Unlock this worktree in Git first")
        );
        assert_eq!(
            deletion_blocker(&Worktree {
                branch: None,
                ..tree()
            }),
            Some("Create a branch before deleting this detached worktree")
        );
    }

    #[test]
    fn project_choices_put_the_open_project_first_once() {
        let choices = project_choices(
            "/a/",
            &["/a".into(), "/b".into(), "~".into()],
            &["/b".into(), "/c".into()],
        );
        assert_eq!(choices, ["/a", "/b", "/c"]);
    }

    #[test]
    fn live_threads_override_stored_ids() {
        let path = "/p-worktrees/mc-a";
        let mut sessions = vec![
            session("moved", "/p", None),
            session("in", "/p", Some(path)),
            session("nested", "/p-worktrees/mc-a/src", None),
            session("gone", "/p", Some(path)),
        ];
        sessions[3].worktree_removed = true;
        let stored = ["moved".to_string(), "archived".to_string()];

        let mut ids = worktree_session_ids(path, &stored, &sessions);
        ids.sort();

        assert_eq!(ids, ["archived", "in", "nested"]);
    }

    #[test]
    fn detach_and_restore_round_trip() {
        let mut linked = session("a", "/p", Some("/p-worktrees/mc-a"));
        linked.branch = Some("mc/a".into());
        linked.provider_session_id = Some("prov".into());
        linked.context_used = Some(10);
        let before = linked.clone();
        detach_session(&mut linked, "/p-worktrees/mc-a", "/p");
        assert!(linked.worktree_removed);
        assert_eq!(linked.cwd, "/p");
        assert_eq!(linked.worktree_cwd.as_deref(), Some("/p-worktrees/mc-a"));
        assert_eq!(
            (
                &linked.branch,
                &linked.provider_session_id,
                linked.context_used
            ),
            (&None, &None, None)
        );
        restore_session(&mut linked, &before);
        assert_eq!(linked.branch.as_deref(), Some("mc/a"));
        assert!(!linked.worktree_removed);

        let mut direct = session("b", "/p-worktrees/mc-a/src", None);
        detach_session(&mut direct, "/p-worktrees/mc-a", "/p");
        assert_eq!(direct.cwd, "/p");
        assert_eq!(
            direct.worktree_cwd.as_deref(),
            Some("/p-worktrees/mc-a/src")
        );
    }
}
