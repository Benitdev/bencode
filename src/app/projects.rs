//! The project rail: which directory BenCode is working in and the list of
//! known projects.
//!
//! Like MonoCode's `syncProjectRailOrder`, the rail order is stable:
//! selecting a project never moves it, and new projects are appended.
//! Path helpers here are pure string operations because the rail and the
//! sidebar call them on every render.

use std::collections::HashSet;
use std::rc::Rc;

use gpui::{Context, PathPromptOptions};

use crate::app::BenCodeApp;
use crate::app::tab_scope::{ProjectReturn, plan_project_return};
use crate::app::thread_state::{TranscriptLoad, TranscriptReady, TranscriptWaiters};
use crate::app::workspace_nav::WorkspaceRequest;
use crate::db::{AppDb, SessionRow};

/// MonoCode `recents.ts` `MAX`.
const RECENT_PROJECT_LIMIT: usize = 20;
/// Threads loaded from SQLite when switching to a project.
const PROJECT_SESSION_LIMIT: usize = 50;

/// `path` without surrounding whitespace or trailing slashes; `/` stays `/`.
fn trim_path(path: &str) -> &str {
    let trimmed = path.trim();
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() && !trimmed.is_empty() {
        "/"
    } else {
        stripped
    }
}

/// Normalised form used for storing and comparing project paths.
pub fn normalize_project_path(path: &str) -> String {
    trim_path(path).to_string()
}

pub fn same_project_path(a: &str, b: &str) -> bool {
    trim_path(a) == trim_path(b)
}

/// `$HOME` (MonoCode `host.home()`).
pub(super) fn home_dir() -> Option<String> {
    std::env::var_os("HOME").map(|home| home.to_string_lossy().into_owned())
}

/// The home folder is no project: Bots' conversations run there, and
/// every other project is inside it.
fn is_home(path: &str, home: Option<&str>) -> bool {
    trim_path(path) == "~" || home.is_some_and(|home| same_project_path(path, home))
}

pub fn is_home_path(path: &str) -> bool {
    is_home(path, home_dir().as_deref())
}

/// Whether `path` is `project` itself or one of its sub-directories.
pub fn is_path_in_project(path: &str, project: &str) -> bool {
    let path = trim_path(path);
    let project = trim_path(project);
    if project.is_empty() {
        return false;
    }
    if project == "/" {
        return path.starts_with('/');
    }
    path.strip_prefix(project)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Distinct session working directories, most recent first, current one on
/// top. A conversation in `home` brings no project with it.
pub(super) fn recent_projects<'a>(
    current_cwd: &str,
    sessions: impl IntoIterator<Item = &'a SessionRow>,
    home: Option<&str>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let of_sessions = sessions
        .into_iter()
        .map(|s| normalize_project_path(&s.cwd))
        .filter(|cwd| !is_home(cwd, home));
    std::iter::once(normalize_project_path(current_cwd))
        .chain(of_sessions)
        .filter(|cwd| !cwd.is_empty() && cwd != "~" && seen.insert(cwd.clone()))
        .take(RECENT_PROJECT_LIMIT)
        .collect()
}

impl BenCodeApp {
    pub(crate) fn session_needs_transcript(&self, id: &str) -> bool {
        self.sessions
            .iter()
            .any(|row| row.id == id && row.unloaded_transcript.is_some())
    }

    pub(crate) fn load_session_transcript(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.session_needs_transcript(id) {
            self.read_session_transcript(id, None, cx);
        }
    }

    /// Queues work that needs the same transcript a pane may already be loading.
    pub(crate) fn with_session_transcript(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
        ready: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
    ) {
        if self.session_needs_transcript(id) {
            self.read_session_transcript(id, Some(Box::new(ready)), cx);
        } else {
            let loaded = self
                .sessions
                .iter()
                .any(|row| row.id == id && !row.blocks_parse_failed);
            ready(self, loaded, cx);
        }
    }

    fn read_session_transcript(
        &mut self,
        id: &str,
        ready: Option<TranscriptReady>,
        cx: &mut Context<Self>,
    ) {
        if let TranscriptLoad::Loading(waiters) = &self.thread_mut(id).transcript_load {
            waiters.borrow_mut().extend(ready);
            return;
        }
        let waiters: TranscriptWaiters = Rc::new(ready.into_iter().collect::<Vec<_>>().into());
        self.thread_mut(id).transcript_load = TranscriptLoad::Loading(waiters.clone());
        self.redraw_thread(id, cx);
        let id = id.to_string();
        let query_id = id.clone();
        self.db_then(
            cx,
            move |db| db.get_session(&query_id),
            move |this, result, cx| {
                let current = this.thread(&id).is_some_and(|state| {
                    matches!(&state.transcript_load, TranscriptLoad::Loading(active)
                        if Rc::ptr_eq(active, &waiters))
                });
                let loaded = current && this.finish_session_transcript(&id, result, cx);
                for ready in waiters.take() {
                    ready(this, loaded, cx);
                }
            },
        );
    }

    fn finish_session_transcript(
        &mut self,
        id: &str,
        result: anyhow::Result<Option<SessionRow>>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.session_needs_transcript(id) {
            match result {
                Ok(Some(row)) if !row.blocks_parse_failed => self.accept_loaded_session(row),
                Ok(Some(_)) => {} // The database already logged the parse failure.
                Ok(None) => log::warn!("thread {id} disappeared while loading its transcript"),
                Err(err) => log::error!("could not load transcript for {id}: {err:#}"),
            }
        }
        let loaded = self.sessions.iter().any(|row| {
            row.id == id && row.unloaded_transcript.is_none() && !row.blocks_parse_failed
        });
        self.thread_mut(id).transcript_load = if loaded {
            TranscriptLoad::Idle
        } else {
            TranscriptLoad::Failed
        };
        if loaded {
            if let Some(session) = self.sessions.iter_mut().find(|row| row.id == id)
                && crate::app::panes::repair_blank_session_harness(session)
            {
                self.persist_session(id);
            }
            self.backfill_backlog_links(cx);
            self.backfill_jira_links(cx);
            cx.notify();
        } else {
            self.redraw_thread(id, cx);
        }
        loaded
    }

    /// Recovered turns can supply a transcript while the sidebar already has
    /// the row. Keep metadata edits made while the read was in flight.
    pub(super) fn accept_loaded_session(&mut self, row: SessionRow) {
        match self
            .sessions
            .iter_mut()
            .find(|session| session.id == row.id)
        {
            Some(session) => session.fill_transcript(row),
            None => self.sessions.push(row),
        }
    }

    /// Selecting a project on the rail (MonoCode `openProjects` followed by
    /// `workspaceNavigation.selectProject`): land on a tab of that project,
    /// then on its focused worktree.
    pub fn switch_project(&mut self, new_cwd: String, cx: &mut Context<Self>) {
        let cwd = normalize_project_path(&new_cwd);
        if cwd.is_empty() || cwd == "~" {
            return;
        }
        self.close_overlay_views();
        // The plan below starts from the focused thread: the tabs' one, not
        // the Bot's, whose blank chat would otherwise move into `cwd`.
        if self.leave_bot_view(cx) {
            self.sync_selection(cx);
        }
        if same_project_path(&self.current_cwd, &cwd) {
            cx.notify();
            return;
        }
        self.return_to_project(&cwd, cx);
        self.set_current_project(cwd.clone());
        // Open panes already hold their threads, so the plan above does not
        // need the rest; they arrive from a background read.
        self.load_sessions_in_background(Some(cwd.clone()), cx);
        // A project new to the rail gets its stats.
        self.refresh_project_stats(cx);
        let focus = self.worktree_focuses.get(&cwd).cloned();
        self.navigate_workspace(&cwd, focus, WorkspaceRequest::Project, cx);
        // Refreshes git/files for the new directory and records the landing.
        self.sync_selection(cx);
    }

    /// "Open folder…" (⌘O): picks one or more folders and opens each as a
    /// project; the last one chosen ends up focused.
    pub fn open_project_dialog(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Open Project".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return, // dismissed
                Ok(Err(err)) => {
                    log::error!("folder picker failed: {err:#}");
                    return;
                }
            };
            let opened = this.update(cx, |app, cx| {
                for path in paths {
                    let path = path.to_string_lossy().into_owned();
                    // MonoCode `rememberProject` takes it out of the archive.
                    app.update_rail_prefs(|prefs| prefs.with_restored(&path), cx);
                    app.switch_project(path, cx);
                }
            });
            if let Err(err) = opened {
                log::debug!("project picked after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Opening a project leaves the full-screen views, as in MonoCode.
    fn close_overlay_views(&mut self) {
        self.surface = None;
        self.settings_open = false;
    }

    fn return_to_project(&mut self, cwd: &str, cx: &gpui::App) {
        let focused = self
            .selected_session()
            .map(|s| (s, self.can_reuse_blank_session(s, cx)));
        let plan = plan_project_return(
            &self.project_return,
            self.tabs.tabs(),
            &self.sessions,
            focused,
            cwd,
        );
        match plan {
            ProjectReturn::Keep => {}
            ProjectReturn::Activate { pane_id } => {
                self.tabs.focus(&pane_id);
            }
            ProjectReturn::ReuseBlank { session_id } => self.move_session(&session_id, cwd, None),
            ProjectReturn::Create => {
                let id = self.create_session_row(cwd, cx);
                self.tabs.open(&id);
            }
        }
    }

    /// Follows the focused thread into its project when it lives outside the
    /// current one (MonoCode sets the project from the opened session), and
    /// reads that project's threads: memory may hold only a few of them.
    pub(super) fn follow_focused_session_project(&mut self, cx: &mut Context<Self>) {
        let Some(cwd) = self
            .selected_session()
            .map(|s| normalize_project_path(&s.cwd))
            .filter(|cwd| !cwd.is_empty() && !is_home_path(cwd))
        else {
            return;
        };
        if !same_project_path(&cwd, &self.current_cwd) {
            self.set_current_project(cwd.clone());
            self.load_sessions_in_background(Some(cwd), cx);
        }
    }

    fn set_current_project(&mut self, cwd: String) {
        if !self
            .recent_projects
            .iter()
            .any(|p| same_project_path(p, &cwd))
        {
            self.recent_projects.push(cwd.clone());
        }
        self.current_cwd = cwd;
    }

    /// Adds `project`'s sidebar rows and the current project's folder
    /// members that are absent from memory. SQLite is read on the
    /// background executor through its own read-only connection (an
    /// in-memory database is read in place) and applied on the UI thread.
    pub(crate) fn load_sessions_in_background(
        &mut self,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let known: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        let members: Vec<String> = self
            .project_folders()
            .iter()
            .flat_map(|f| f.session_ids.iter())
            .filter(|id| !known.contains(id))
            .cloned()
            .collect();
        if project.is_none() && members.is_empty() {
            return;
        }
        let request = SessionsRequest {
            project,
            known,
            members,
        };
        // Whose folders `members` came from: the current project may change
        // before the read lands.
        let folders_of = self.current_cwd.clone();
        let Some(path) = self.db.file_path() else {
            let loaded = read_sessions(&self.db, &request);
            self.apply_loaded_sessions(loaded, &folders_of, cx);
            return;
        };
        let task = cx.background_executor().spawn(async move {
            let db = AppDb::open_reader(&path)?;
            Ok(read_sessions(&db, &request))
        });
        cx.spawn(async move |this, cx| {
            let loaded: anyhow::Result<LoadedSessions> = task.await;
            match loaded {
                Ok(loaded) => {
                    if let Err(err) = this.update(cx, |app, cx| {
                        app.apply_loaded_sessions(loaded, &folders_of, cx)
                    }) {
                        log::debug!("sessions loaded after app drop: {err:#}");
                    }
                }
                Err(err) => log::error!("could not open the session reader: {err:#}"),
            }
        })
        .detach();
    }

    /// Rows already in memory win over the read: they may have changed
    /// since. Folder members the database no longer has leave the folders
    /// of `folders_of`, the project they were read from.
    fn apply_loaded_sessions(
        &mut self,
        loaded: LoadedSessions,
        folders_of: &str,
        cx: &mut Context<Self>,
    ) {
        let mut known: HashSet<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        let mut fresh: Vec<SessionRow> = loaded
            .rows
            .into_iter()
            .filter(|row| known.insert(row.id.clone()))
            .collect();
        let repaired: Vec<String> = fresh
            .iter_mut()
            .filter_map(|row| {
                crate::app::panes::repair_blank_session_harness(row).then(|| row.id.clone())
            })
            .collect();
        let gone: Vec<String> = loaded
            .gone
            .into_iter()
            .filter(|id| !known.contains(id))
            .collect();
        let changed = !fresh.is_empty();
        self.sessions.extend(fresh);
        for id in &repaired {
            self.persist_session(id);
        }
        if !gone.is_empty() {
            self.remove_sessions_from_folders_of(folders_of, &gone, cx);
        }
        if changed {
            self.backfill_backlog_links(cx);
            self.backfill_jira_links(cx);
            cx.notify();
        }
    }
}

/// What [`read_sessions`] looks up; owned so it can cross threads.
struct SessionsRequest {
    project: Option<String>,
    /// Threads already in memory, not read again.
    known: Vec<String>,
    /// Folder members not in memory.
    members: Vec<String>,
}

#[derive(Default)]
struct LoadedSessions {
    rows: Vec<SessionRow>,
    /// Folder members the database no longer has.
    gone: Vec<String>,
}

/// Failures are logged and leave that part out, as the UI-thread load did.
fn read_sessions(db: &AppDb, request: &SessionsRequest) -> LoadedSessions {
    let mut loaded = LoadedSessions::default();
    if let Some(cwd) = &request.project {
        match db.list_sessions_for_cwd(cwd, PROJECT_SESSION_LIMIT, &request.known) {
            Ok(rows) => loaded.rows = rows,
            Err(err) => log::error!("failed to load sessions for {cwd}: {err:#}"),
        }
    }
    for id in &request.members {
        if loaded.rows.iter().any(|row| &row.id == id) {
            continue;
        }
        match db.get_session(id) {
            Ok(Some(row)) => loaded.rows.push(row),
            Ok(None) => loaded.gone.push(id.clone()),
            Err(err) => log::error!("could not load folder member {id}: {err:#}"),
        }
    }
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_projects_are_unique_and_current_first() {
        let session = |cwd: &str| SessionRow {
            cwd: cwd.into(),
            ..Default::default()
        };
        let projects = recent_projects(
            "/here",
            &[session("/a"), session("/here/"), session("/a"), session("")],
            None,
        );
        assert_eq!(projects, ["/here", "/a"]);
    }

    #[test]
    fn a_conversation_in_the_home_folder_is_no_project() {
        let session = |cwd: &str| SessionRow {
            cwd: cwd.into(),
            ..Default::default()
        };
        let projects = recent_projects(
            "/Users/me/app",
            &[
                session("/Users/me"),
                session("/Users/me/"),
                session("~"),
                session("/Users/me/b"),
            ],
            Some("/Users/me"),
        );
        assert_eq!(projects, ["/Users/me/app", "/Users/me/b"]);
    }

    #[test]
    fn project_paths_ignore_trailing_slashes() {
        assert!(same_project_path("/a/b/", "/a/b"));
        assert!(!same_project_path("/a/b", "/a/bc"));
        assert_eq!(normalize_project_path(" / "), "/");
    }

    #[test]
    fn sub_directories_belong_to_their_project() {
        assert!(is_path_in_project("/a/b", "/a/b/"));
        assert!(is_path_in_project("/a/b/c", "/a/b"));
        assert!(!is_path_in_project("/a/bc", "/a/b"));
        assert!(is_path_in_project("/anything", "/"));
        assert!(!is_path_in_project("/a", ""));
    }
}
